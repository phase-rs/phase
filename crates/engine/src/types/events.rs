use serde::{Deserialize, Serialize};

use super::counter::CounterType;
use crate::game::combat::{AttackTarget, BlockHistoryPair};
use crate::game::game_object::{
    AttachTarget, ExileSupplier, LinkedAbilitySource, PairedExileSupplier,
};
use crate::game::object_reads::{SnapshotCounters, SnapshotPt};
use crate::types::ability::AttachmentReferent;
#[cfg(test)]
use crate::types::ability::AttackRelationReading;

use super::ability::{
    AbilityCost, AbilityDefinition, AbilityTag, AdditionalCostInstancePayment, AttachmentKind,
    ChosenAttribute, CostPaidObjectSnapshot, EffectKind, FilterProp, TargetFilter, TargetRef,
    ThisWayCause, TriggerDefinitionOccurrenceRef, TriggerDefinitionRef, TriggerEntry, TypeFilter,
    TypedFilter,
};
use super::card::PrintedCardRef;
use super::card_printing::SharedPrinting;
use super::card_type::{CardType, CoreType, Supertype};
use super::display_only::DisplayOnly;
pub use super::event_kinds::{ActivatedAbilityKind, BendingType, ClashResult, PlayerActionKind};
use super::game_state::{
    AttachmentSnapshot, AttackDeclarationRecord, InstructionLead, LKISnapshot, LinkedExileSnapshot,
    ManaSpentSourceSnapshot, TriggerSourceContext, ZoneChangeCombatStatus, ZoneChangeRecord,
};
use super::identifiers::{
    CardId, ObjectId, ObjectIdentityBinding, ObjectIncarnationRef, TrackedSetId,
};
use super::keywords::Keyword;
use super::mana::ManaCost;
use super::mana::{ManaColor, ManaType};
use super::phase::Phase;
use super::player::{PlayerCounterKind, PlayerId};
use super::stickers::StickerKind;
use super::triggers::ExploredCard;
use super::zones::Zone;

/// Provenance of an effective P/T report; only committed boundary reports animate.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum PowerToughnessChangeKind {
    #[default]
    LayerReevaluation,
    BoundaryPresentation,
}

/// CR 121.1: Default `nth_in_step` for `CardDrawn` events deserialized from
/// older serialized state that predates the field. `1` means "first draw" —
/// the most permissive default for `ExceptFirstDrawInDrawStep` evaluators
/// (mirrors the natural draw-step behavior).
fn default_nth_in_step() -> u32 {
    1
}

fn default_nth_in_turn() -> u32 {
    1
}

/// CR 115.1 + CR 113.8 + CR 601.2c: the stack object that announced a target,
/// recorded when the target is chosen. "That spell or ability's controller"
/// names that stack object, not the source permanent an ability's
/// `BecomesTarget.source_id` points at (CR 113.7a).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "data")]
pub enum Targeter {
    /// A spell, by its announcement identity. Control of a spell can change
    /// while it is on the stack (CR 109.4), so its controller is read live, or
    /// as it last existed there once it has left (CR 608.2h).
    Spell(super::game_state::SpellAnnouncement),
    /// An activated or triggered ability. Its controller is fixed once it is on
    /// the stack (CR 113.8): the event's `source_controller`.
    Ability(super::ability::StackAbilityKind),
}

/// A passive, viewer-safe snapshot of one face seen during a hidden-zone search.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LibrarySearchCardFaceView {
    pub name: String,
    pub mana_cost: ManaCost,
    pub mana_value: u32,
    pub colors: Vec<ManaColor>,
    pub card_type: CardType,
    pub keywords: Vec<Keyword>,
    pub power: Option<i32>,
    pub toughness: Option<i32>,
    pub loyalty: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub printed_ref: Option<PrintedCardRef>,
}

/// CR 400.7: search knowledge is bound to the exact incarnation that was
/// looked at, never merely to a reusable object storage id.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LibrarySearchCardView {
    pub owner: PlayerId,
    pub zone: Zone,
    pub identity: ObjectIncarnationRef,
    pub card_id: CardId,
    /// The searched card's printing; card-level, so it covers every face. Display-only:
    /// CR 203.1 + CR 206.1, a printing has no effect on game play, so no rules or AI path
    /// reads it. Absent from the wire when empty.
    #[serde(default, skip_serializing_if = "DisplayOnly::is_none")]
    pub printing: DisplayOnly<Option<SharedPrinting>>,
    pub current_face: LibrarySearchCardFaceView,
    pub front_face: LibrarySearchCardFaceView,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub back_face: Option<LibrarySearchCardFaceView>,
}

/// CR 605.1a + CR 605.1b + CR 605.4a: Records whether a `ManaAdded` event was
/// produced by tapping a mana source, and whether the coupled `TapsForMana`
/// triggered mana abilities have already been resolved.
///
/// A triggered mana ability (CR 605.1b) resolves immediately after the mana
/// ability that triggered it, without using the stack (CR 605.4a). During an
/// auto-tapped cost payment the engine resolves those triggers inline so the
/// bonus mana is available for the affordability check; `FromTapTriggersResolved`
/// marks such events so the deferred post-action trigger scan does not resolve
/// them a second time.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ManaTapState {
    /// Mana not produced by a tap — effects, triggers, convoke, doublers.
    #[default]
    NotFromTap,
    /// Produced by tapping a source (CR 605.1a tap cost); coupled `TapsForMana`
    /// triggered mana abilities have not yet been resolved.
    FromTap,
    /// Produced by tapping a source; coupled triggered mana abilities were
    /// already resolved inline during cost payment (CR 605.4a).
    FromTapTriggersResolved,
}

/// CR 605.4a + CR 608.2p: Controls how a mana production event is offered
/// to triggered mana abilities. Ordinary triggers can observe every state.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ManaAbilityTriggerState {
    /// Coupled triggered mana abilities have not yet resolved.
    #[default]
    Pending,
    /// Coupled triggered mana abilities resolved inline during a payment.
    InlineResolved,
    /// With loop detection off, only ordinary triggers may observe a triggered
    /// mana ability’s production. This prevents new mana-trigger chains.
    ObserversOnly,
}

impl ManaAbilityTriggerState {
    pub fn is_pending(&self) -> bool {
        matches!(self, Self::Pending)
    }
}

/// CR 603.2c + CR 608.2p: One recipient event represents the whole mana
/// ability resolution, regardless of how many players received its mana.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum ManaResolutionShare {
    /// An additional recipient's event or a payload recorded before totals.
    #[default]
    RecipientOnly,
    /// CR 614.1a: Total mana added across all recipients after replacement.
    WholeResolution { total: u32 },
}

impl ManaResolutionShare {
    pub fn is_recipient_only(&self) -> bool {
        matches!(self, Self::RecipientOnly)
    }
}

/// CR 603.10 + CR 605.3b: Who owns an activation event's trigger observation.
/// A mana ability's activation is observed at its own boundary, before the
/// ability resolves (CR 603.10); the event then travels on through payment
/// ledgers and the action's event list as already observed, so no later
/// collector — live scan, durable cost ledger, or delayed-trigger match —
/// observes it a second time (CR 603.2c: an ability triggers only once each
/// time its trigger event occurs).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ActivationTriggerState {
    /// Observed by the action's ordinary trigger collection (a stack-using or
    /// loyalty activation), or a mana activation not yet at its boundary.
    #[default]
    Pending,
    /// Already observed at the activation boundary, with the outcome of that
    /// observation.
    CollectedAtActivation { observers: ActivationObservers },
}

impl ActivationTriggerState {
    pub fn is_pending(&self) -> bool {
        matches!(self, Self::Pending)
    }
}

/// CR 603.2 + CR 603.5: What observing an activation at its boundary bound.
/// `Bound` means at least one trigger was admitted for the event — whether its
/// context was queued or then pruned (a remembered accept with no legal target
/// still spends a "triggers only once each turn" limit). A bound observation has consequences
/// a mana-tap undo cannot reverse.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ActivationObservers {
    Unbound,
    Bound,
}

/// CR 602.1a + CR 602.2b + CR 601.2h + CR 605.3: the activation cost (everything
/// before the colon) of the definition an activation was bound to, captured
/// before any of its cost was paid — for stack-using and mana-ability
/// activations alike. Never re-read from the source afterwards: a cost may
/// have moved it, resetting its abilities (CR 400.7).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum BoundActivationCost {
    /// No binding is known: an event or record decoded from a state that
    /// predates this fact, or a mana activation resumed without its
    /// pre-payment definition. Readers fail closed.
    #[default]
    Unknown,
    /// The bound definition carries no cost (`AbilityDefinition::cost` is
    /// `None`; engine-built definitions only — no printed activated ability
    /// lacks one, CR 602.1). The activation paid nothing.
    Costless,
    /// CR 602.1a: the bound definition's activation cost. Boxed so the
    /// payload does not grow every `GameEvent` (serde is transparent).
    Cost(Box<AbilityCost>),
}

impl BoundActivationCost {
    /// From the definition the activation is bound to (`None` = no binding).
    pub fn of_definition(def: Option<&AbilityDefinition>) -> Self {
        match def {
            None => Self::Unknown,
            Some(def) => def
                .cost
                .clone()
                .map_or(Self::Costless, |cost| Self::Cost(Box::new(cost))),
        }
    }

    /// CR 305.6: a basic land type's intrinsic "{T}: Add [mana symbol]", whose
    /// activation cost is `{T}`.
    pub fn basic_land_intrinsic() -> Self {
        Self::Cost(Box::new(AbilityCost::Tap))
    }

    pub fn is_unknown(&self) -> bool {
        matches!(self, Self::Unknown)
    }
}

impl ManaTapState {
    /// True when the mana was produced by tapping a source, regardless of
    /// whether the coupled triggered mana abilities have been resolved yet.
    pub fn tapped_for_mana(self) -> bool {
        !matches!(self, ManaTapState::NotFromTap)
    }

    /// Pre-resolution tap state for a freshly produced mana event: `FromTap`
    /// when the source was tapped, `NotFromTap` otherwise.
    pub fn from_tap(tapped: bool) -> Self {
        if tapped {
            ManaTapState::FromTap
        } else {
            ManaTapState::NotFromTap
        }
    }

    /// Serde `skip_serializing_if` predicate — omit the default from the wire.
    pub(crate) fn is_not_from_tap(&self) -> bool {
        matches!(self, ManaTapState::NotFromTap)
    }
}

/// CR 103.1 / CR 706: one round of the starting-player d20 roll-off.
/// `rolls` are in seat order; round 1 contains every seat, and each later
/// round contains exactly the previous round's tied-max group (CR 103.1
/// reroll). The high roller of the final round becomes the starting player.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContestRound {
    pub rolls: Vec<(PlayerId, u8)>,
}

/// CR 400.7 + CR 608.2b: One attachment on an [`EventObjectSnapshot`], addressed by
/// exact incarnation rather than by raw `ObjectId`.
///
/// The live sibling is [`crate::types::game_state::AttachmentSnapshot`], which stores a
/// bare `ObjectId`. That is a look-back convenience: by the time an event subject is
/// evaluated, the storage id may have been reused by a *new* object (CR 400.7), so a raw
/// id is not proof of identity. This record therefore carries the full
/// [`ObjectIncarnationRef`] and is never rebound to whatever currently sits at that id.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventAttachmentSnapshot {
    pub identity: ObjectIncarnationRef,
    pub controller: PlayerId,
    pub kind: AttachmentKind,
}

/// CR 506.1 + CR 509.1: The subject's combat role as it stood at capture time.
///
/// `related_objects` is the exact-incarnation set the subject blocks or is blocked by.
/// Combat maps are keyed by raw `ObjectId` and are mutated (and cleared at end of
/// combat) after the event is captured, so a `CombatRelation` predicate that re-read them
/// at trigger time could match a different object — hence the frozen identity set.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventCombatSnapshot {
    pub attacking: bool,
    pub blocking: bool,
    pub blocked: bool,
    pub attacking_alone: bool,
    pub blocking_alone: bool,
    /// CR 506.2: The player or planeswalker being attacked, when the subject is attacking.
    pub defending_player: Option<PlayerId>,
    pub related_objects: Vec<ObjectIncarnationRef>,
}

/// CR 603.10a: Per-turn history facts copied off the authoritative ledgers *while the
/// subject's identity is still known*, rather than re-read later by `ObjectId`.
///
/// Re-reading later is the bug this closes: the turn ledgers are keyed by raw
/// `ObjectId`, so after the subject leaves and a new object takes its id (CR 400.7), a
/// history lookup would answer for the wrong object.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventObjectHistorySnapshot {
    pub was_dealt_damage_this_turn: bool,
    pub entered_this_turn: bool,
    /// CR 506.2: Defenders this subject attacked this turn.
    pub attacked_defenders_this_turn: Vec<PlayerId>,
    pub blocked_this_turn: bool,
    /// CR 603.6a: `(from, to)` zone transitions recorded for this exact incarnation.
    pub zone_changes_this_turn: Vec<(Option<Zone>, Zone)>,
    /// CR 122.1: Counters placed on this subject this turn, retaining actor and type.
    pub counters_put_on_this_turn: Vec<EventCounterHistoryEntry>,
}

/// CR 122.1: One "counters were put on this object this turn" record, retaining the actor
/// and counter kind so `CountersPutOnThisTurn { by, counter }` can be answered from the
/// snapshot alone.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventCounterHistoryEntry {
    pub actor: PlayerId,
    pub counter: CounterType,
    pub count: u32,
}

/// Object-to-object relations the subject participates in, each stored by exact
/// incarnation. A raw `ObjectId` here would let a *returned* object (a new incarnation at
/// the same id, CR 400.7) satisfy a `SaddledSource`/`ConvokedSource` predicate it never
/// earned.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventObjectRelationSnapshot {
    /// CR 702.164a: Sources that saddled this subject.
    pub saddled_sources: Vec<ObjectIncarnationRef>,
    /// CR 702.51a: Creatures that convoked this subject.
    pub convoked_sources: Vec<ObjectIncarnationRef>,
    /// Tracked-set memberships published for this exact incarnation, with the cause that
    /// put it there.
    pub tracked_sets: Vec<EventTrackedSetMembership>,
}

/// One concrete tracked-set membership for the subject, retaining the optional cause so
/// `TrackedSetFiltered { caused_by, .. }` is answerable without a live set lookup.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventTrackedSetMembership {
    pub set_id: TrackedSetId,
    pub caused_by: Option<ThisWayCause>,
}

/// CR 400.7 + CR 608.2b + CR 701.50a: An immutable, identity-exact projection of the
/// object an event happened *to*, captured at the instruction that caused the event.
///
/// This exists because the engine's event payloads carry a raw `ObjectId`, and by the time
/// an event's observers run (replacement `valid_card` filtering, trigger `valid_card`
/// matching) the subject may have left the battlefield, or — worse — a *different* object
/// may now occupy that storage id. Under CR 400.7 that is a new object, so answering a
/// predicate about "the creature that connived" from live state keyed by `ObjectId` can
/// silently answer about someone else. Every candidate fact an observer can ask about the
/// subject is therefore frozen here at capture time.
///
/// Deliberately **not** a second `GameObject`: it stores only facts the reachable subject
/// grammar can interrogate. No ability/replacement/static definitions, no display
/// metadata, and no card-database payload enter the event.
///
/// Deliberately **not** `Default`: an absent field must never be readable as evidence that
/// the event-time fact was false. Backward compatibility lives at the enclosing
/// `Option<Box<EventObjectSnapshot>>`, not inside the record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventObjectSnapshot {
    /// CR 400.7: the exact `(ObjectId, incarnation)` this snapshot speaks for.
    pub identity: ObjectIncarnationRef,
    pub controller: PlayerId,
    pub owner: PlayerId,
    pub zone: Zone,

    pub name: String,
    pub core_types: Vec<CoreType>,
    pub subtypes: Vec<String>,
    pub supertypes: Vec<Supertype>,
    pub colors: Vec<ManaColor>,
    pub keywords: Vec<Keyword>,
    /// CR 208.1: Power/toughness as of capture.
    pub power: SnapshotPt,
    pub toughness: SnapshotPt,
    /// CR 208.4b + CR 613.4b: layer-7b base P/T, so `PtComparison { scope: Base }` and
    /// `PowerExceedsBase` are answerable from the snapshot.
    pub base_power: SnapshotPt,
    pub base_toughness: SnapshotPt,
    /// CR 202.3: effective mana value as of capture.
    pub mana_value: u32,
    /// CR 122.1: counters on the subject as of capture.
    pub counters: SnapshotCounters,

    pub is_token: bool,
    pub is_commander: bool,
    pub tapped: bool,
    pub face_down: bool,
    pub transformed: bool,
    pub is_suspected: bool,
    pub is_renowned: bool,
    pub is_saddled: bool,
    /// Capture-time derived fact (the existing `object_has_no_abilities` authority).
    /// Derived at capture because the ability list itself is deliberately not carried.
    pub has_no_abilities: bool,

    pub attachments: Vec<EventAttachmentSnapshot>,
    /// CR 702.16e: the subject's protector, when it has one.
    pub protector: Option<PlayerId>,
    pub combat: EventCombatSnapshot,
    pub history: EventObjectHistorySnapshot,
    pub relations: EventObjectRelationSnapshot,
}

/// CR 603.10 + CR 603.10d: what a `ControllerChanged` event records about the
/// moment immediately before its instruction.
///
/// Deliberately not an `Option`: the absent case is a named policy. A payload
/// saved before this field existed, any event built without an instruction
/// capture, or a change a full layer evaluation derived on a board with no
/// look-back control-change trigger to read it
/// (`triggers::look_back_control_change_listener_exists`), is `Unrecorded`,
/// and `Unrecorded` never authorizes a look-back control-change trigger. It is
/// never reconstructed from current state.
///
/// `Observed` holds only the key of its observation in
/// `GameState::control_change_observations`. The observation itself (latched
/// watcher contexts, an exact subject snapshot) can describe hidden cards (a
/// face-down card exiled with Duplicity), and events are cloned into many
/// carriers: prompts, pending triggers, logs, the live stream. Keeping it out of
/// the event means no carrier can expose it; viewer projections drop the one
/// table instead (CR 400.2).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ControlChangeEvidence {
    #[default]
    Unrecorded,
    Observed(u64),
}

impl ControlChangeEvidence {
    pub fn is_unrecorded(&self) -> bool {
        matches!(self, Self::Unrecorded)
    }
}

/// CR 603.10d: the immediately-before facts of one control change.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ControlChangeObservation {
    /// CR 400.7 + CR 110.1: the changing object's exact incarnation, zone and
    /// characteristics immediately before its instruction.
    pub subject: EventObjectSnapshot,
    /// CR 603.10: every functioning look-back control-change watcher, with its
    /// controller, immediately before the instruction. One list is shared by
    /// every event the instruction publishes.
    pub watchers: std::sync::Arc<Vec<TriggerSourceContext>>,
    /// CR 603.2d + CR 603.10d: every functioning trigger-doubling static, with
    /// its controller, immediately before the instruction. A look-back
    /// watcher's trigger counts its additional triggers against these, not
    /// against a doubler the instruction itself moved or removed.
    #[serde(default, skip_serializing_if = "latched_doublers_are_empty")]
    pub doublers: std::sync::Arc<Vec<LatchedTriggerDoubler>>,
    /// CR 603.10 + CR 113.7a: for a change a full layer evaluation derived,
    /// every functioning gain-side control-change watcher ("when you gain
    /// control of ~"), with its controller, immediately AFTER the change. A
    /// derived change is published at the next drain, after later instructions
    /// of the same resolution may have moved its watcher (CR 608.2c), so its
    /// gain-side triggers are collected from this latch and never from a later
    /// board. `None` (an instruction-published change, or a payload saved
    /// before this field): the gain side is an ordinary trigger, collected from
    /// the board.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gain_watchers: Option<std::sync::Arc<Vec<TriggerSourceContext>>>,
    /// CR 603.2d + CR 603.10: the functioning trigger-doubling statics, with
    /// their controllers, on the same post-change board `gain_watchers` was
    /// latched on. A latched gain-side trigger is counted against these, not
    /// against the board at publication (where a doubler may have left).
    #[serde(default, skip_serializing_if = "latched_doublers_are_empty")]
    pub gain_doublers: std::sync::Arc<Vec<LatchedTriggerDoubler>>,
}

/// CR 603.2d: one functioning "triggers an additional time" static ability
/// (`StaticMode::DoubleTriggers`) as it stood when latched: its source, as an
/// observed source context (its controller is "you", and its chosen
/// attributes answer source-relative scope such as "of the chosen type"), the
/// spawning-event predicate and the trigger-source scope.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LatchedTriggerDoubler {
    pub source: TriggerSourceContext,
    pub cause: super::statics::TriggerCause,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub affected: Option<super::ability::TargetFilter>,
}

impl LatchedTriggerDoubler {
    pub fn source_id(&self) -> ObjectId {
        self.source.identity.reference.object_id
    }

    pub fn controller(&self) -> PlayerId {
        self.source.lki.controller
    }
}

fn latched_doublers_are_empty(doublers: &std::sync::Arc<Vec<LatchedTriggerDoubler>>) -> bool {
    doublers.is_empty()
}

/// CR 608.2e + CR 603.10d: one control-change instruction's immediately-before
/// capture: the shared watcher latch plus every candidate subject's snapshot.
///
/// Built by `gain_control::capture_control_change_instruction` (the single
/// writer) after the instruction's entrance settle and before its first
/// mutation. A player-scope fan-out builds it once, before its first seat, and
/// keeps it in `GameState::control_change_captures` under the id its template's
/// head carries, so every seat (including one resumed from a parked
/// continuation) publishes against the same pre-instruction board.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ControlChangeInstructionCapture {
    pub watchers: std::sync::Arc<Vec<TriggerSourceContext>>,
    #[serde(default, skip_serializing_if = "latched_doublers_are_empty")]
    pub doublers: std::sync::Arc<Vec<LatchedTriggerDoubler>>,
    pub subjects: Vec<EventObjectSnapshot>,
}

impl ControlChangeInstructionCapture {
    /// The observation for `object_id`, when it was in the captured population.
    pub fn observation_for(&self, object_id: ObjectId) -> Option<ControlChangeObservation> {
        self.subjects
            .iter()
            .find(|subject| subject.identity.object_id == object_id)
            .map(|subject| ControlChangeObservation {
                subject: subject.clone(),
                watchers: self.watchers.clone(),
                doublers: self.doublers.clone(),
                gain_watchers: None,
                gain_doublers: std::sync::Arc::default(),
            })
    }
}

/// CR 608.2e: what a fan-out driver hands its control-change node(s).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ControlChangeInstructionCarrier {
    /// The template's single control-change action is its head, so the
    /// driver's pre-seat capture is that action's immediately-before board.
    /// The id keys `GameState::control_change_captures`; the capture itself
    /// stays out of the ability, so no viewer copy carries it.
    Captured(u64),
    /// The template's control-change actions can't share one boundary (more
    /// than one, or one behind a retained prefix). Their events publish
    /// `Unrecorded` evidence: no observation is substituted. Coverage marks
    /// every such producer unsupported (`PLAYER_SCOPE_CONTROL_BOUNDARY_GAP`).
    Unobservable,
}

/// A player-scope link's pre-seat capture (`GameState::control_change_captures`)
/// and the members it has already published.
///
/// The engine applies one simultaneous action seat by seat, so a later seat
/// can find a member whose live controller already moved: a layer-dependent
/// consequence of an earlier seat (an Aura's controller changing who controls
/// the enchanted creature), or the same member moved by an earlier seat. The
/// first is still the captured board's change (CR 608.2e: the action is
/// processed once, simultaneously), so it publishes its captured observation.
/// The second would be a second change of one member within one action, so it
/// publishes `Unrecorded`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ControlChangeLink {
    pub capture: std::sync::Arc<ControlChangeInstructionCapture>,
    #[serde(default, skip_serializing_if = "std::collections::BTreeSet::is_empty")]
    pub published: std::collections::BTreeSet<ObjectId>,
}

/// CR 613.1b + CR 603.2: a control change a full layer evaluation derived and no
/// instruction announced, waiting to be published into an action's event buffer
/// (`layers::publish_layer_control_changes`). `subject` is the exact incarnation
/// whose controller the pass changed (CR 400.7); `event` is always the
/// `GameEvent::ControllerChanged` it publishes.
#[derive(Debug, Clone, PartialEq)]
pub struct QueuedControlChange {
    pub subject: ObjectIncarnationRef,
    pub event: GameEvent,
}

/// How an [`EventObjectSnapshot`] can answer a given [`TargetFilter`] shape.
///
/// This is a *structural* classification, computed without a game state, so a parser gate
/// can assert at card-data generation time that every reachable Connives subject filter is
/// answerable from an event snapshot — before any card reaches the runtime.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum EventObjectFilterSupport {
    /// Fully answerable from the embedded snapshot (plus external, non-candidate context).
    Supported,
    /// Structurally reachable but necessarily `false` for an event subject, because the
    /// selector addresses a domain a permanent subject cannot be in — e.g. `ExiledBySource`
    /// (the subject is on the battlefield, not exiled with the source) or the stack-only
    /// target predicates (CR 701.50 connives a permanent, not a stack entry).
    ///
    /// Distinct from `Unsupported`: this is a decided `false`, not a coverage gap.
    PermanentDomainFalse,
    /// Not answerable from an event snapshot. Not reachable from the current subject
    /// grammar; if a parser change ever makes it reachable, the gate fails and this
    /// classification (and the evaluator) must be extended.
    Unsupported,
}

impl EventObjectFilterSupport {
    /// Fold a **conjunction** (`And`, and a `Typed` filter's types + properties, which the
    /// live evaluator combines with `.all()`).
    ///
    /// `Unsupported` dominates: an unanswerable conjunct makes the whole shape
    /// unanswerable, and the gate must fail. Otherwise a *single* `PermanentDomainFalse`
    /// conjunct decides the whole conjunction false — `false && x == false` — so
    /// `Typed { Creature, props: [HasSingleTarget] }` is domain-false, not "supported".
    fn combine_conjunction(children: impl IntoIterator<Item = Self>) -> Self {
        let mut domain_false = false;
        for c in children {
            match c {
                Self::Unsupported => return Self::Unsupported,
                Self::PermanentDomainFalse => domain_false = true,
                Self::Supported => {}
            }
        }
        if domain_false {
            Self::PermanentDomainFalse
        } else {
            // An empty conjunction is vacuously true, hence answerable.
            Self::Supported
        }
    }

    /// Fold a **disjunction** (`Or`, `FilterProp::AnyOf`, `TypeFilter::AnyOf`).
    ///
    /// `Unsupported` still dominates. But a disjunction is domain-false only when *every*
    /// branch is — `false || x == x` — so one answerable branch keeps the whole expression
    /// answerable, with the domain-false branch simply contributing `false`.
    fn combine_disjunction(children: impl IntoIterator<Item = Self>) -> Self {
        let mut saw_supported = false;
        for c in children {
            match c {
                Self::Unsupported => return Self::Unsupported,
                Self::Supported => saw_supported = true,
                Self::PermanentDomainFalse => {}
            }
        }
        if saw_supported {
            Self::Supported
        } else {
            // Empty or all-domain-false: decided false, not a coverage gap.
            Self::PermanentDomainFalse
        }
    }

    /// Negation of a decided-false is a decided-*true* — still answerable, hence
    /// `Supported`. Only an unanswerable inner shape stays unanswerable.
    fn negate(self) -> Self {
        match self {
            Self::Unsupported => Self::Unsupported,
            Self::Supported | Self::PermanentDomainFalse => Self::Supported,
        }
    }
}

impl EventObjectSnapshot {
    /// Structurally classify whether a [`TargetFilter`] can be evaluated against an event
    /// subject snapshot, without a game state.
    ///
    /// This is the gate that keeps the snapshot honest as the parser grows: card-data
    /// generation asserts that every parsed Connives `valid_card` classifies as *not*
    /// `Unsupported`. If a future parser change makes a new filter shape reachable from
    /// `parse_trigger_subject`, the gate fails and this classification — and the evaluator
    /// beside it — must be extended in the same change.
    ///
    /// Exhaustive by construction: no wildcard arm, so adding an engine `TargetFilter`
    /// variant is a compile error here rather than a silent `Unsupported`.
    pub fn classify_filter_shape(filter: &TargetFilter) -> EventObjectFilterSupport {
        use EventObjectFilterSupport::{PermanentDomainFalse, Supported, Unsupported};
        match filter {
            // ---- constants + identity: answered from the embedded snapshot ----
            // `None` is classified for exhaustiveness even though the subject grammar
            // does not currently emit it.
            TargetFilter::None | TargetFilter::Any => Supported,
            // CR 400.7: compared as exact (id, incarnation), never as a raw id.
            TargetFilter::SelfRef => Supported,
            // No parent-ability context exists for an ordinary Connives matcher, so this
            // fails closed rather than resolving the candidate from live state.
            TargetFilter::ParentTarget => Supported,
            // Compared against the exact attachment target derived from the trigger source.
            TargetFilter::AttachedTo => Supported,
            TargetFilter::HasChosenName | TargetFilter::Named { .. } => Supported,

            // ---- composites: recurse against the same snapshot ----
            TargetFilter::Typed(typed) => Self::classify_typed_filter(typed),
            TargetFilter::Not { filter } => Self::classify_filter_shape(filter).negate(),
            TargetFilter::Or { filters } => EventObjectFilterSupport::combine_disjunction(
                filters.iter().map(Self::classify_filter_shape),
            ),
            TargetFilter::And { filters } => EventObjectFilterSupport::combine_conjunction(
                filters.iter().map(Self::classify_filter_shape),
            ),
            // Concrete embedded membership + cause, then recurse the inner filter.
            TargetFilter::TrackedSetFiltered { filter, .. } => Self::classify_filter_shape(filter),

            // ---- permanent-domain false: reachable, but necessarily false ----
            // A Connive subject is a permanent on the battlefield; it is not currently
            // exiled with the source, so no exile-link payload is carried for it.
            TargetFilter::ExiledBySource => PermanentDomainFalse,
            // CR 701.50a connives a *permanent*, never a stack entry.
            TargetFilter::StackAbility { .. } | TargetFilter::StackSpell => PermanentDomainFalse,
            // Player-axis selectors: false on the object axis. This preserves current
            // semantics for a nonsensical player-Connives subject rather than inventing one.
            TargetFilter::Player
            | TargetFilter::Controller
            | TargetFilter::SourceController
            | TargetFilter::Opponent
            | TargetFilter::Owner
            | TargetFilter::AllPlayers
            | TargetFilter::ScopedPlayer
            | TargetFilter::SpecificPlayer { .. }
            | TargetFilter::PlayerWhoChoseLabel { .. }
            | TargetFilter::PlayerMatching { .. }
            | TargetFilter::Neighbor { .. }
            | TargetFilter::DefendingPlayer { .. }
            | TargetFilter::SourceChosenPlayer
            | TargetFilter::OriginalController
            | TargetFilter::TriggeringPlayer
            | TargetFilter::TriggeringSpellController
            | TargetFilter::TriggeringSpellOwner
            | TargetFilter::TriggeringSourceController
            | TargetFilter::EventTargetController
            | TargetFilter::ParentTargetController
            | TargetFilter::ParentTargetOwner
            // CR 108.3 + CR 508.1d: per-member owner anchor — denotes players,
            // never the conniving permanent itself.
            | TargetFilter::AffectedObjectOwner
            | TargetFilter::PostReplacementSourceController
            | TargetFilter::PostReplacementDamageTargetOwner => PermanentDomainFalse,

            // ---- unsupported: not reachable from the subject grammar today ----
            // Answering any of these would require resolving the candidate (or an engine
            // referent) out of live state, which is exactly what this snapshot forbids.
            // If the parser ever reaches one, the gate fails and it must be handled here.
            TargetFilter::GrantingObject { .. }
            | TargetFilter::SourceOrPaired
            | TargetFilter::SpecificObject { .. }
            | TargetFilter::LastCreated
            | TargetFilter::LastRevealed
            | TargetFilter::LastZoneChanged
            | TargetFilter::CostPaidObject
            | TargetFilter::AmassedArmy
            | TargetFilter::ChosenCard
            | TargetFilter::TrackedSet { .. }
            | TargetFilter::ChoiceResult
            | TargetFilter::ChoiceAssignment { .. }
            | TargetFilter::ExiledCardByIndex { .. }
            | TargetFilter::TriggeringSource
            | TargetFilter::CastingSpell
            | TargetFilter::EventTarget
            // CR 506.3: needs live combat state (the attacker's current attack target)
            // and may be a planeswalker permanent; unlike `DefendingPlayer` it is not
            // a player-axis selector the snapshot can answer `false` for.
            | TargetFilter::AttackedPlayerOrPlaneswalker
            | TargetFilter::ParentTargetSlot { .. }
            | TargetFilter::DeclaredPlayer { .. }
            | TargetFilter::OriginalSource
            | TargetFilter::PostReplacementDamageTarget
            // CR 615.5 + CR 615: object/compound referents never reachable from
            // the Connive subject grammar; resolving them needs live state.
            | TargetFilter::PostReplacementDamageSource
            | TargetFilter::ControllerAndControlledPermanents { .. }
            | TargetFilter::ChosenDamageSource { .. } => Unsupported,
        }
    }

    /// Classify a `Typed` filter. Its type axis and its controller axis are always
    /// answerable — types from the embedded core/sub/supertypes (with the Changeling rule
    /// read off embedded keywords), the controller by comparing the embedded controller to
    /// an externally resolved `ControllerRef` — so support is decided by its property list.
    fn classify_typed_filter(typed: &TypedFilter) -> EventObjectFilterSupport {
        EventObjectFilterSupport::combine_conjunction(
            typed
                .type_filters
                .iter()
                .map(Self::classify_type_filter)
                .chain(typed.properties.iter().map(Self::classify_prop)),
        )
    }

    /// Every type axis is answerable from the embedded types + keywords. Matched
    /// exhaustively anyway, so that a new engine `TypeFilter` variant is a compile error
    /// here rather than a silently-assumed `Supported`.
    fn classify_type_filter(ty: &TypeFilter) -> EventObjectFilterSupport {
        use EventObjectFilterSupport::Supported;
        match ty {
            TypeFilter::Creature
            | TypeFilter::Land
            | TypeFilter::Artifact
            | TypeFilter::Enchantment
            | TypeFilter::Instant
            | TypeFilter::Sorcery
            | TypeFilter::Planeswalker
            | TypeFilter::Battle
            | TypeFilter::Kindred
            | TypeFilter::Permanent
            | TypeFilter::Card
            | TypeFilter::Scheme
            | TypeFilter::Any
            | TypeFilter::Subtype(_) => Supported,
            TypeFilter::Non(inner) => Self::classify_type_filter(inner).negate(),
            TypeFilter::AnyOf(types) => EventObjectFilterSupport::combine_disjunction(
                types.iter().map(Self::classify_type_filter),
            ),
        }
    }

    /// Structurally classify one [`FilterProp`] against the event-subject snapshot.
    ///
    /// Exhaustive by construction — no wildcard arm.
    fn classify_prop(prop: &FilterProp) -> EventObjectFilterSupport {
        use EventObjectFilterSupport::{PermanentDomainFalse, Supported, Unsupported};
        match prop {
            // ---- embedded status bits / designations ----
            FilterProp::Token
            | FilterProp::NonToken
            | FilterProp::IsCommander
            | FilterProp::Tapped
            | FilterProp::Untapped
            | FilterProp::FaceDown
            | FilterProp::Transformed
            | FilterProp::Suspected
            | FilterProp::Renowned
            | FilterProp::IsSaddled => Supported,

            // ---- embedded characteristics ----
            FilterProp::WithKeyword { .. }
            | FilterProp::HasKeywordKind { .. }
            | FilterProp::WithoutKeyword { .. }
            | FilterProp::WithoutKeywordKind { .. }
            | FilterProp::HasColor { .. }
            | FilterProp::NotColor { .. }
            | FilterProp::ColorCount { .. }
            | FilterProp::CardTypeCount { .. }
            | FilterProp::HasSupertype { .. }
            | FilterProp::NotSupertype { .. }
            | FilterProp::Historic
            | FilterProp::NotHistoric
            | FilterProp::Cmc { .. }
            | FilterProp::ManaValueParity { .. }
            | FilterProp::HasNoAbilities => Supported,

            // ---- embedded P/T (current + layer-7b base) ----
            FilterProp::PtComparison { .. }
            | FilterProp::PowerGTSource
            | FilterProp::ToughnessGTPower
            | FilterProp::PowerExceedsBase => Supported,

            // ---- embedded counters; threshold may be resolved externally ----
            FilterProp::Counters { .. } | FilterProp::Modified => Supported,

            // ---- embedded zone ----
            FilterProp::InZone { .. } | FilterProp::InAnyZone { .. } => Supported,

            // ---- embedded controller/owner vs externally resolved ControllerRef ----
            FilterProp::Owned { .. } | FilterProp::ProtectorMatches { .. } => Supported,

            // ---- exact-identity comparisons against the trigger source ----
            // CR 400.7: a returned object at the same storage id is *another* object.
            FilterProp::Another => Supported,

            // ---- embedded attachments ----
            FilterProp::EnchantedBy
            | FilterProp::EquippedBy
            | FilterProp::HasAttachment { .. }
            | FilterProp::HasAnyAttachmentOf { .. } => Supported,

            // ---- embedded combat role; candidate membership never re-read ----
            FilterProp::Attacking { .. }
            | FilterProp::Blocking
            | FilterProp::BlockStatus { .. }
            | FilterProp::AttackingAlone
            | FilterProp::BlockingAlone
            | FilterProp::CombatRelation { .. } => Supported,

            // ---- embedded exact source relations ----
            FilterProp::SaddledSource | FilterProp::ConvokedSource => Supported,
            // CR 702.122c: the crew ledger is keyed by the subject's own
            // incarnation, which the snapshot carries (look-back arm in filter.rs).
            FilterProp::CrewedThisTurn { .. } => Supported,
            // CR 701.14a: the fight ledger is keyed by the subject's own
            // incarnation, which the snapshot carries (look-back arm in filter.rs).
            FilterProp::FoughtThisTurn => Supported,

            // ---- embedded per-turn history ----
            FilterProp::WasDealtDamageThisTurn
            | FilterProp::DealtDamageThisTurn { .. }
            | FilterProp::EnteredThisTurn
            | FilterProp::AttackedThisTurn { .. }
            | FilterProp::BlockedThisTurn
            | FilterProp::AttackedOrBlockedThisTurn
            | FilterProp::ZoneChangedThisTurn { .. }
            | FilterProp::CountersPutOnThisTurn { .. } => Supported,

            // ---- embedded tracked-set membership ----
            FilterProp::InTrackedSet { .. } => Supported,

            // ---- candidate name embedded; reference half is external context ----
            FilterProp::Named { .. }
            | FilterProp::SameName
            | FilterProp::SameNameAsParentTarget
            | FilterProp::DifferentNameFrom { .. }
            | FilterProp::NameMatchesAnyPermanent { .. }
            | FilterProp::SharesQuality { .. }
            | FilterProp::IsChosenCreatureType { .. }
            | FilterProp::IsChosenCardType => Supported,

            // ---- composites ----
            FilterProp::AnyOf { props } => {
                EventObjectFilterSupport::combine_disjunction(props.iter().map(Self::classify_prop))
            }
            FilterProp::Not { prop } => Self::classify_prop(prop).negate(),

            // ---- permanent-domain false: stack-only predicates ----
            // CR 701.50a: the subject is a permanent, not a spell/ability on the stack, so
            // these are decided `false` rather than fabricated from a fake target list.
            FilterProp::HasSingleTarget
            | FilterProp::Targets { .. }
            | FilterProp::TargetsOnly { .. }
            | FilterProp::Modal
            // CR 722.3d: a prepare spell is a Stack-zone object by definition, so a
            // permanent subject is a decided false, not a gap.
            | FilterProp::PrepareSpell => PermanentDomainFalse,

            // ---- unsupported: needs a live candidate lookup or an unmodeled field ----
            // Not reachable from the subject grammar today. Reaching one fails the gate,
            // which is the designed signal to extend the snapshot + evaluator together.
            // CR 701.15b/c: goad is a designation on the LIVE permanent (its `goaded_by`
            // set, read by game/filter.rs `FilterProp::Goaded => !obj.goaded_by.is_empty()`).
            // Neither EventObjectSnapshot nor ZoneChangeRecord carries a goaded field, and the
            // runtime already fail-closes it (game/filter.rs zone-change-record matcher).
            // Classify Unsupported so a future goaded event-subject filter fails the reach gate
            // LOUDLY rather than silently reading an ungoaded snapshot. Deferred follow-up
            // (option a): snapshot goaded onto EventObjectSnapshot + ZoneChangeRecord.
            FilterProp::Goaded
            // CR 722.3a: prepared is a designation on the LIVE permanent
            // (`GameObject::prepared`). The departure ledger carries it
            // (`LKISnapshot` / `ZoneChangeRecord::was_prepared`, read by the
            // runtime), but the event-subject projection (`EventObjectSnapshot`)
            // this reach gate walks does not, so an event-subject prepared
            // filter cannot be answered from a snapshot. Classify Unsupported so
            // a future prepared event-subject filter fails the reach gate LOUDLY
            // rather than silently reading an unprepared projection. Deferred
            // follow-up (option a): snapshot prepared onto EventObjectSnapshot.
            | FilterProp::Prepared
            | FilterProp::WasPlayed
            | FilterProp::CastFromZone { .. }
            | FilterProp::CastThisTurn { .. }
            // CR 108.2 + CR 108.2b: event snapshots retain token status but not whether
            // a nontoken object is a copy, so card representation cannot be reconstructed.
            | FilterProp::RepresentedByCard
            | FilterProp::ControllerChoseLabel { .. }
            | FilterProp::ControllerMatches { .. }
            | FilterProp::BlockingSource
            | FilterProp::HasHasteOrControlledSinceTurnBegan
            | FilterProp::ControlledContinuouslySinceTurnBegan
            | FilterProp::CanEnchant { .. }
            | FilterProp::ManaCostIn { .. }
            | FilterProp::ManaSymbolCount { .. }
            | FilterProp::Foretold
            | FilterProp::HasAdventure
            // CR 607.2a: This compares against an object linked in the live
            // exile-link side table, which event snapshots deliberately omit.
            | FilterProp::SameNameAsExiledBySource
            | FilterProp::AttachedTo { to: AttachmentReferent::Source }
            | FilterProp::AttachedTo { to: AttachmentReferent::Recipient }
            | FilterProp::AttachedTo { to: AttachmentReferent::Player { .. } }
            | FilterProp::AttachedTo { to: AttachmentReferent::DeclaredTarget { .. } }
            // CR 701.3a: event snapshots carry no host relation, exactly as they
            // carry none for the other four referents, so a `Host` filter must
            // fail the reach gate LOUDLY rather than read an unhosted snapshot.
            | FilterProp::AttachedTo {
                to: AttachmentReferent::Host { .. },
            }
            | FilterProp::Unpaired
            | FilterProp::OtherThanEarlierTargets
            | FilterProp::OtherThanTriggerObject
            | FilterProp::MostPrevalentCreatureTypeIn { .. }
            | FilterProp::IsChosenColor { .. }
            | FilterProp::MatchesLastChosenCardPredicate
            | FilterProp::DistinctFrom { .. }
            | FilterProp::CouldBeTargetedByTriggeringSpell
            | FilterProp::HasXInManaCost
            | FilterProp::HasXInActivationCost
            | FilterProp::WasKicked
            | FilterProp::HasManaAbility
            // CR 903.3: needs the live deck-pool commander registry (owner-scoped),
            // not the subject snapshot. Parsed only inside mana-spend SPELL filters
            // (CR 106.6 / CR 603.7a), which are evaluated live at the casting site —
            // never from the event-subject grammar.
            | FilterProp::SharesCreatureTypeWithCommander
            | FilterProp::Other { .. } => Unsupported,
        }
    }
}

/// Display tier of a life total against its starting total: above half, above a
/// quarter, else.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LifeTier {
    High,
    Mid,
    Low,
}

/// Further multiples of the starting total a life bar can show (2x through 10x).
pub const MAX_LIFE_BAR_LAYERS: u8 = 9;

/// The numbers a life bar is drawn from, in life points.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct LifeBarView {
    /// The denominator, always positive.
    pub starting: i32,
    /// The part of the total within the starting total: `0..=starting`.
    pub filled: i32,
    /// `0` at or below the starting total, `1` for 2x, capped at
    /// [`MAX_LIFE_BAR_LAYERS`].
    pub layer: u8,
    /// The filled part of the current layer, `0` when `layer` is `0`.
    pub layer_filled: i32,
    /// Life above the starting total, `0` at or below it.
    pub surplus: i32,
}

/// A life total measured against its starting life total, for display.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct LifeProjection {
    pub tier: LifeTier,
    /// Absent for an unbounded total, which has no bar.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bar: Option<LifeBarView>,
}

impl LifeProjection {
    /// An unbounded (infinite) total: the high tier and no bar.
    pub const UNBOUNDED: Self = Self {
        tier: LifeTier::High,
        bar: None,
    };

    /// The single computation of a finite total's projection. `None` when
    /// `starting` is not positive, which leaves nothing to measure against.
    pub fn of(life: i32, starting: i32) -> Option<Self> {
        if starting <= 0 {
            return None;
        }
        let narrow = crate::game::arithmetic::i64_to_i32_saturating;
        let (life, start) = (i64::from(life), i64::from(starting));
        // Compared by multiplication, so an odd starting total is never truncated.
        let tier = if 2 * life > start {
            LifeTier::High
        } else if 4 * life > start {
            LifeTier::Mid
        } else {
            LifeTier::Low
        };
        let layer = if life > 0 {
            ((life - 1) / start).min(i64::from(MAX_LIFE_BAR_LAYERS))
        } else {
            0
        };
        let layer_filled = if layer == 0 {
            0
        } else {
            (life - layer * start).clamp(0, start)
        };
        Some(Self {
            tier,
            bar: Some(LifeBarView {
                starting,
                filled: narrow(life.clamp(0, start)),
                layer: layer as u8,
                layer_filled: narrow(layer_filled),
                surplus: narrow((life - start).max(0)),
            }),
        })
    }
}

/// A displayed life total together with its projection.
///
/// A bare integer, the form written before the projection existed, decodes as a
/// total with no projection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct ReportedLife {
    pub total: i32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub projection: Option<LifeProjection>,
}

impl<'de> Deserialize<'de> for ReportedLife {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(ReportedLifeVisitor)
    }
}

struct ReportedLifeVisitor;

impl ReportedLifeVisitor {
    fn bare<E: serde::de::Error>(total: impl TryInto<i32>) -> Result<ReportedLife, E> {
        let total = total
            .try_into()
            .map_err(|_| E::custom("life total is out of range"))?;
        Ok(ReportedLife {
            total,
            projection: None,
        })
    }
}

impl<'de> serde::de::Visitor<'de> for ReportedLifeVisitor {
    type Value = ReportedLife;

    fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("a life total or a { total, projection } map")
    }

    fn visit_i64<E: serde::de::Error>(self, total: i64) -> Result<Self::Value, E> {
        Self::bare(total)
    }

    fn visit_u64<E: serde::de::Error>(self, total: u64) -> Result<Self::Value, E> {
        Self::bare(total)
    }

    /// A deserializer over JS values may hand a whole number over as a float.
    fn visit_f64<E: serde::de::Error>(self, total: f64) -> Result<Self::Value, E> {
        if total.fract() != 0.0 || total < f64::from(i32::MIN) || total > f64::from(i32::MAX) {
            return Err(E::custom("life total is not a whole number in range"));
        }
        Self::bare(total as i32)
    }

    fn visit_map<A: serde::de::MapAccess<'de>>(self, map: A) -> Result<Self::Value, A::Error> {
        #[derive(Deserialize)]
        struct Full {
            total: i32,
            #[serde(default)]
            projection: Option<LifeProjection>,
        }
        let Full { total, projection } =
            Full::deserialize(serde::de::value::MapAccessDeserializer::new(map))?;
        Ok(ReportedLife { total, projection })
    }
}

/// A life total reported alongside the change that produced it, for display.
///
/// Outside `RenderingStrict` its `PartialEq` is always true, which is what makes it safe to carry
/// inside a [`GameEvent`]. The event can be retained as resolution context, and a life
/// total moves every iteration of a drain loop. A derived `PartialEq` would therefore make
/// two otherwise-equivalent cycle points differ by this display reading alone. Being
/// equality-transparent there, the reading cannot perturb `GameState` equality, while the change
/// itself (`amount`) stays fully compared.
///
/// `None` means nothing was reported: an event from a peer or a recording older than this
/// field, where a consumer falls back to the accompanying state snapshot. A bare integer,
/// written before the projection existed, decodes as a total with no projection.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
#[serde(transparent)]
pub struct LifeTotalReading(pub Option<ReportedLife>);

impl LifeTotalReading {
    /// Whether no total was reported, so serialization can leave the key out entirely.
    pub fn is_unreported(&self) -> bool {
        self.0.is_none()
    }

    /// The reported total, without its projection.
    pub fn total(&self) -> Option<i32> {
        self.0.map(|reading| reading.total)
    }
}

/// Under `RenderingStrict` it compares the reading its `Debug` renders.
impl PartialEq for LifeTotalReading {
    fn eq(&self, other: &Self) -> bool {
        let LifeTotalReading(total) = self;
        !crate::types::mana::rendering_strict() || total == &other.0
    }
}

impl Eq for LifeTotalReading {}

/// The damage whose result a life change is: it names that damage's source.
/// The direction is the sign of the change's `amount` (CR 119.3):
/// - `amount > 0` is the lifelink gain a source's damage causes (CR 120.3f +
///   CR 702.15b), naming the source that dealt the damage, whoever it hit. On
///   the paths measured the engine reports it after every hit of that source in
///   the same action; that is observed behavior, not guaranteed (a gain settled
///   inline before its hit is possible in principle, and the client then falls
///   back to merging it). A gain parked on a replacement choice (CR 616.1)
///   settles later without those hits.
/// - every other named change is the loss that damage dealt to this player
///   causes (CR 120.3a), including a loss replaced down to 0. Its `DamageDealt`
///   (same `source_id`, target = this player) is reported after this loss.
///
/// A change that is not the result of damage is unnamed.
///
/// Equality-transparent like [`LifeTotalReading`]: the name is display metadata, and
/// event comparisons (trigger ordering, loop detection) must not tell two equal
/// losses from different sources apart. Assert `.0`, never the whole event.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
#[serde(transparent)]
pub struct DamageResultSource(pub Option<ObjectId>);

impl DamageResultSource {
    /// Whether no source is named, so serialization can leave the key out entirely.
    pub fn is_unreported(&self) -> bool {
        self.0.is_none()
    }
}

/// Under `RenderingStrict` it compares the source its `Debug` renders.
impl PartialEq for DamageResultSource {
    fn eq(&self, other: &Self) -> bool {
        let DamageResultSource(source) = self;
        !crate::types::mana::rendering_strict() || source == &other.0
    }
}

impl Eq for DamageResultSource {}

/// CR 701.43: the way a permanent came to be exerted. CR 701.43d links an attack
/// exert to its own "when you do" trigger (CR 607.2h), so that trigger must not
/// see an exert paid as part of an activated ability's cost.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ExertOrigin {
    /// CR 701.43d: the optional cost of attacking ("exert this creature as it attacks").
    #[default]
    AttackCost,
    /// CR 602.2b + CR 605.3b: an `{Exert}` cost of an activated ability.
    AbilityCost,
}

/// CR 603.7: whether a triggered ability that triggered is an ability of its
/// source or a delayed triggered ability an effect created. Public projection
/// of the scheduler's private firing identity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum TriggeredAbilityOrigin {
    /// A triggered ability its source has (CR 603.1).
    SourceAbility,
    /// CR 603.7: a delayed triggered ability.
    Delayed,
}

/// CR 104.3: why a player lost the game.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum LossReason {
    /// CR 704.5a / CR 704.6a / CR 904.13b: their life total (where life is shared, their team's) is 0 or less.
    LifeTotal,
    /// CR 704.5b: they attempted to draw from an empty library.
    DrewFromEmptyLibrary,
    /// CR 704.5c / CR 704.6b: poison counters at the threshold `players::poison_loss_measure` applies.
    Poison,
    /// CR 704.6c: 21 or more combat damage from one commander.
    CommanderDamage,
    /// CR 104.3a / CR 810.8b / CR 904.13b: they (or, where life is shared, their teammate) conceded.
    Conceded,
    /// CR 104.3e: an effect stated that they lose.
    EffectStatedLoss,
    /// CR 104.2b: an effect stated that an opponent of theirs wins.
    OpponentWon,
}

/// Public terminal classification; each producer owns its rule-specific reason.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum StackResolutionOutcome {
    /// CR 608.2n + CR 608.2p: instructions and removal have completed.
    #[default]
    Resolved,
    /// CR 608.2b: all announced targets were illegal at resolution start.
    AllTargetsIllegal,
    /// CR 603.4: the intervening-if recheck removed the ability without resolving.
    InterveningIfFalse,
    /// CR 603.3d: a required legal target was unavailable during placement.
    NoLegalTarget,
    /// CR 701.6a: the spell or ability was countered and removed from the stack.
    Countered,
}

impl StackResolutionOutcome {
    pub fn counts_as_resolution_attempt(self) -> bool {
        match self {
            Self::Resolved | Self::AllTargetsIllegal | Self::InterveningIfFalse => true,
            Self::NoLegalTarget | Self::Countered => false,
        }
    }
}

/// A completed pile operation whose identities and positions have distinct audiences.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LibraryPileOperation {
    Partition,
    BottomOrder,
    /// CR 404.3: the private submission ordering approved graveyard arrivals.
    GraveyardOrder,
    BottomPlacement,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LibraryPileDisclosure {
    pub operation: LibraryPileOperation,
    pub player: PlayerId,
    /// CR 701.20a: Revealed identities, sorted independently of library position.
    pub face_up_names: Vec<String>,
    /// CR 701.20e + CR 401.4: Private membership or order, with public length.
    pub private_cards: Vec<ObjectId>,
    /// CR 723.4: Captured at emission and removed from viewer projections.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) audience: Vec<PlayerId>,
}

impl LibraryPileDisclosure {
    pub fn for_viewer(&self, viewer: Option<PlayerId>) -> Self {
        let mut disclosure = self.clone();
        if viewer.is_none_or(|viewer| !self.audience.contains(&viewer)) {
            disclosure.private_cards.fill(ObjectId(0));
        }
        disclosure.audience.clear();
        disclosure
    }

    pub(crate) fn project_action(&self, action: &mut crate::types::actions::GameAction) {
        use crate::types::actions::GameAction;
        match self.operation {
            LibraryPileOperation::Partition => {
                if let GameAction::SubmitPilePartition { pile_a } = action {
                    pile_a.clone_from(&self.private_cards);
                }
            }
            LibraryPileOperation::BottomOrder | LibraryPileOperation::GraveyardOrder => {
                if let GameAction::SelectCards { cards } = action {
                    cards.clone_from(&self.private_cards);
                }
            }
            LibraryPileOperation::BottomPlacement => {}
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "data")]
pub enum GameEvent {
    GameStarted,
    /// CR 700.3a + CR 401.4: Record membership or placement without exposing private linkage.
    LibraryPileDisclosed(Box<LibraryPileDisclosure>),
    /// CR 400.2 + CR 701.23e: private knowledge captured while searching a
    /// hidden zone is transported only to its latched audience; it is not a
    /// public reveal or a searched-a-library marker.
    HiddenSearchViewed {
        searcher: PlayerId,
        cards: Vec<LibrarySearchCardView>,
        audience: Vec<PlayerId>,
    },
    TurnStarted {
        player_id: PlayerId,
        turn_number: u32,
    },
    /// CR 500.7: One extra turn was created after the turn identified by
    /// `anchor`; `player_id` is the beneficiary. CR 805.8: In a shared-team-turn
    /// game, both ids are the corresponding shared-turn representatives.
    ExtraTurnCreated {
        player_id: PlayerId,
        anchor: PlayerId,
    },
    PhaseChanged {
        phase: Phase,
    },
    /// CR 603.2b + CR 805.4d: the beginning of `phase` as one appropriate player's step — the
    /// context of a phase trigger's firing for that player. Never emitted into the event stream.
    PhaseChangedFor {
        phase: Phase,
        player: PlayerId,
    },
    /// `player_id` is the player who now receives priority, not the passer.
    PriorityPassed {
        player_id: PlayerId,
    },
    SpellCast {
        card_id: CardId,
        controller: PlayerId,
        object_id: ObjectId, // CR 601.2a: The spell object on the stack
        /// CR 202.3e + CR 601.2i: Mana value while this cast was on the stack,
        /// including the announced value of X. Optional for legacy and
        /// synthetic events that do not carry cast-time characteristics.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cast_mana_value: Option<u32>,
        /// CR 601.2h: Total mana actually paid for this cast. Zero is a known payment.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cast_mana_spent: Option<u32>,
        /// CR 400.7: The incarnation that became cast.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cast_incarnation: Option<u64>,
        /// CR 607.2a + CR 601.2i: Linked ability suppliers for the exiled card
        /// occurrence that became cast.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        linked_exile: Vec<LinkedAbilitySource>,
    },
    /// CR 702.140c + CR 730.2: A mutating creature spell merged with a target
    /// creature, forming a mutated permanent. Emitted by
    /// `merge::merge_object_onto`. `merged_id` is the surviving permanent's
    /// `ObjectId` (the target creature's, kept per CR 730.2c); `merging_id` is the
    /// component card/token that merged onto it; `controller` is the merging
    /// spell's controller. "Whenever this creature mutates" triggers (CR 702.140d)
    /// listen here — downstream condition handling is deferred (no Phase-1 card
    /// needs it), but the event is observable now.
    Mutated {
        merged_id: ObjectId,
        merging_id: ObjectId,
        controller: PlayerId,
    },
    /// Unstable Host/Augment: a card with augment combined with a Host
    /// creature, forming a merged permanent. Emitted by `augment.rs`.
    /// `merged_id` is the surviving permanent's `ObjectId` (the Host
    /// creature's continuity id); `augmenting_id` is the augment component that
    /// merged onto it; `controller` is the player who performed the combine.
    ///
    /// Distinct from `Mutated`: Augment reuses merge-like bookkeeping but is a
    /// separate mechanic and must not satisfy `TriggerMode::Mutates`.
    Augmented {
        merged_id: ObjectId,
        augmenting_id: ObjectId,
        controller: PlayerId,
    },
    /// CR 701.42a + CR 712.4a: The two cards of a meld pair were put onto the
    /// battlefield back faces up and combined, as a single permanent represented
    /// by both cards. Emitted only once the melded permanent has entered the
    /// battlefield — never for a meld that fails (CR 701.42c). `object_id` is the
    /// melded permanent, which keeps the instigating card's `ObjectId`;
    /// `partner_id` is the other card of the pair, now its second component.
    ///
    /// Distinct from `Mutated`: melding enters a new object onto the battlefield
    /// (CR 701.42a), whereas a CR 730.2b merge is not a battlefield entry. No
    /// printed card triggers on melding, so this event dispatches no trigger key;
    /// it drives the game log and the frontend's meld animation.
    Melded {
        object_id: ObjectId,
        partner_id: ObjectId,
        controller: PlayerId,
    },
    /// CR 707.10: A spell was copied onto the stack. A copy of a spell isn't
    /// cast, so this is a distinct event from `SpellCast` — copy-sensitive
    /// triggers (Magecraft, "whenever you copy a spell") fire on this, while
    /// cast-only triggers (Prowess, storm, cascade) do not.
    SpellCopied {
        card_id: CardId,
        controller: PlayerId,
        object_id: ObjectId,   // the copy's stack object id
        original_id: ObjectId, // CR 707.10: the spell that was copied
    },
    /// CR 107.1b + CR 601.2f: The caster has chosen the value of X for a
    /// pending cast whose cost contained `ManaCostShard::X`.
    XValueChosen {
        player: PlayerId,
        object_id: ObjectId,
        value: u32,
    },
    /// CR 602.2b + CR 601.2i + CR 605.3: An activated ability has become
    /// activated (all costs paid). Emitted for every activation, including
    /// mana abilities (CR 605.3: activating a mana ability follows CR 602.2;
    /// it then resolves immediately without using the stack, CR 605.3b).
    /// `kind` tells the three apart, so "that isn't a mana ability"
    /// qualifiers (`TriggerCondition::ActivatedAbilityIsNonMana`, Burning-Tree
    /// Shaman) are a real check, and triggers without that carve-out (Elrond,
    /// Moon-Reader; Avalanche of Sector 7) see mana activations.
    AbilityActivated {
        /// CR 602.2a: "Its controller is the player who activated the ability."
        /// Required so `extract_player_from_event` can resolve "that player" /
        /// `TargetFilter::TriggeringPlayer` references in the resolving
        /// ability's effect (Burning-Tree Shaman, Flamescroll Celebrant).
        player_id: PlayerId,
        source_id: ObjectId,
        /// CR 605.1a + CR 606.2: Which kind of activated ability this was.
        /// `#[serde(default)]` keeps older serialized `AbilityActivated` events
        /// (which predate this field) deserializing as `Normal`.
        #[serde(default)]
        kind: ActivatedAbilityKind,
        /// CR 113.7 + CR 113.7a + CR 400.7: The source's last known information, present only
        /// when the source was on the battlefield when the ability was announced
        /// and a cost moved it off before the ability became activated (a
        /// sacrificed Treasure or Clue). Activation triggers read the source's
        /// characteristics and controller from it. `None` when the source is
        /// still where it was, or was activated from another zone.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        departed_source_lki: Option<Box<LKISnapshot>>,
        /// CR 603.10 + CR 603.2c: `CollectedAtActivation` for a mana ability's
        /// activation, whose triggers were collected at its boundary (with
        /// what that observation bound); every later collector skips it.
        /// Omitted on the wire when `Pending`.
        #[serde(default, skip_serializing_if = "ActivationTriggerState::is_pending")]
        trigger_state: ActivationTriggerState,
        /// CR 602.2a + CR 113.7a: the stack object this activation created — the
        /// ability "that ability" / "it" names for a trigger on this event, never
        /// another object of the same source. `None` when the activation used no
        /// stack (a mana-ability activation, CR 605.3b) and for an event decoded from
        /// a state predating the field. Omitted on the wire when `None`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        stack_entry: Option<ObjectId>,
        /// CR 602.1a + CR 603.2 + CR 603.10: the activation's own cost, bound before
        /// payment (`BoundActivationCost`). A trigger reads it from the event it is
        /// matching — never from the source, the stack, or `pending_activations`.
        /// Public: it is the activated ability's text (CR 602.2a, CR 605.3).
        /// `Unknown` for an event predating the field; omitted on the wire then.
        #[serde(default, skip_serializing_if = "BoundActivationCost::is_unknown")]
        activation_cost: BoundActivationCost,
        /// CR 606.4 + CR 602.2b + CR 603.4: loyalty counters actually removed
        /// to pay this activation, after replacement effects. `None` is unknown
        /// or inapplicable; a tracked zero is `Some(0)`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        loyalty_counters_removed: Option<u32>,
    },
    /// CR 603.6a: Enters-the-battlefield and zone-change triggers fire on this
    /// event. `from` is `None` when an object is created directly in a zone
    /// without a prior zone — e.g., a token is created on the battlefield
    /// (CR 111.1 + CR 603.6a: "an object that enters the battlefield as a
    /// token is created in the battlefield zone"). Treating token creation
    /// as a `ZoneChanged` event means every ETB trigger matcher (Elvish
    /// Vanguard, Soul Warden, Panharmonicon) automatically fires for tokens
    /// without bespoke per-matcher code paths.
    ZoneChanged {
        object_id: ObjectId,
        from: Option<Zone>,
        to: Zone,
        /// CR 603.10: Boxed to keep `GameEvent` variant size small. The record
        /// can be ~200 bytes and is only populated for this one variant; every
        /// other consumer (and every other event) would pay that cost inline.
        record: Box<ZoneChangeRecord>,
    },
    LifeChanged {
        player_id: PlayerId,
        /// CR 119.3: the life gained (positive) or lost (negative). The rules
        /// amount is a `u32`; an amount past `i32::MAX` reports `i32::MAX` for a
        /// gain and `-i32::MAX` for a loss, and the per-turn gained/lost
        /// counters carry the whole amount.
        amount: i32,
        /// CR 119.3 + CR 810.9a: displayed life after this settled change:
        /// shared-side total for a pooled seat, otherwise individual life,
        /// with its projection against the starting life total.
        /// Each event carries its intermediate reading, not the final snapshot.
        /// `player_id` and `amount` still identify the individual gain or loss.
        /// Missing on older events; clients retain their snapshot fallback.
        /// A bare integer from an older writer carries no projection.
        #[serde(default, skip_serializing_if = "LifeTotalReading::is_unreported")]
        new_total: LifeTotalReading,
        /// The source whose damage this change is the result of: the loss that
        /// damage dealt to this player causes (CR 120.3a), or, when `amount > 0`,
        /// the lifelink gain it causes (CR 120.3f + CR 702.15b). Unset on every
        /// other life change.
        #[serde(default, skip_serializing_if = "DamageResultSource::is_unreported")]
        damage_source: DamageResultSource,
    },
    ManaAdded {
        player_id: PlayerId,
        mana_type: ManaType,
        source_id: ObjectId,
        /// Whether this mana came from tapping a source, and whether the
        /// coupled `TapsForMana` triggered mana abilities (CR 605.1a + CR 605.1b)
        /// have already been resolved. Consumed by the `TapsForMana` trigger
        /// matcher and by the post-action trigger scan's double-resolution guard.
        #[serde(default, skip_serializing_if = "ManaTapState::is_not_from_tap")]
        tap_state: ManaTapState,
    },
    /// CR 106.12a: A mana ability whose activation cost includes the `{T}`
    /// symbol (CR 106.12) resolved and produced mana. Emitted **exactly once
    /// per resolution** — unlike `ManaAdded`, which is per mana unit (CR 106.4)
    /// pool accounting. The `TapsForMana` trigger matcher keys off this event
    /// so triggers like Vorinclex fire once per tap, not once per mana point.
    TappedForMana {
        player_id: PlayerId,
        source_id: ObjectId,
        /// The full set of mana units produced by this resolution. Consumed by
        /// `TriggerEventManaType` (one trigger-event mana per distinct color).
        produced: Vec<ManaType>,
        /// CR 605.4a: Tracks whether the coupled `TapsForMana` triggered mana
        /// abilities have already resolved — the post-action double-resolution
        /// guard and the inline resolver's Pass-2 flip key off this.
        #[serde(default, skip_serializing_if = "ManaTapState::is_not_from_tap")]
        tap_state: ManaTapState,
    },
    /// CR 605.1b + CR 608.2p: An activated mana ability reports one aggregate
    /// event per recipient, including abilities without a tap cost. A completed
    /// activation with no output reports one empty event for its activator.
    /// A triggered mana ability reports an event per mana instruction that
    /// deposits mana. With loop detection off, only ordinary triggers can
    /// observe those triggered-mana production events.
    ManaAbilityProduced {
        player_id: PlayerId,
        source_id: ObjectId,
        produced: Vec<ManaType>,
        #[serde(
            default,
            skip_serializing_if = "ManaResolutionShare::is_recipient_only"
        )]
        resolution: ManaResolutionShare,
        #[serde(default, skip_serializing_if = "ManaAbilityTriggerState::is_pending")]
        trigger_state: ManaAbilityTriggerState,
    },
    /// CR 500.5 + CR 703.4q: A single mana unit was emptied from a player's
    /// pool during the step-end empty event after the CR 616.1 replacement
    /// pipeline resolved. `source_id` is the unit's original producer
    /// (mirrors `ManaAdded::source_id`).
    ManaPoolEmptied {
        player_id: PlayerId,
        source_id: ObjectId,
        color: ManaType,
    },
    /// Mana burn: a player lost life for mana unspent when one of CR 500.1's
    /// five phases ended. Pre-M10 only — the current rules have no such rule
    /// (glossary "Mana Burn (Obsolete)": "Older versions of the rules stated
    /// that unspent mana caused a player to lose life"), so this is emitted
    /// only for a custom format declaring `LegacyRuleSet.mana_burn`.
    ///
    /// Distinct from the Yurlok-class life loss a card's static ability
    /// causes at the same seam: that is a card doing something, this is the
    /// format's rules being older. A log that conflated them would tell a
    /// player the wrong reason they are at 14 life.
    ManaBurn {
        player_id: PlayerId,
        /// The number of mana units that emptied — a count, so `u32` like
        /// `apply_empty_mana_pool_decisions` returns. Under mana burn the
        /// emptied count IS the life lost, which is why no second tally exists.
        amount: u32,
    },
    /// CR 614.1a + CR 703.4q: A `Transform(_)` step-end mana handler (Horizon
    /// Stone, Kruphix, Omnath, Ozai) recolored a unit in place during the
    /// step-end empty event. The unit stays in the pool with its new color.
    ManaRecolored {
        player_id: PlayerId,
        from: ManaType,
        to: ManaType,
    },
    PermanentTapped {
        object_id: ObjectId,
        /// The source that caused the tap, if tapped by an external effect.
        /// `None` for self-initiated taps (mana abilities, attacking, crew, costs).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        caused_by: Option<ObjectId>,
        /// CR 400.7 + CR 608.2h: the incarnation of the permanent that became
        /// tapped. If it leaves the battlefield and returns before a trigger
        /// that reads "that permanent's controller" resolves (Royal Decree vs.
        /// a blink), the returned permanent is a new object; this names the one
        /// that was tapped. `None` on legacy events.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        incarnation: Option<u64>,
    },
    /// CR 701.43a: A permanent was exerted by `player`, either as an optional
    /// attack cost (CR 701.43d) or as part of an activated ability's cost.
    /// Fires the linked `TriggerMode::Exerted` "when you do" trigger (Combat
    /// Celebrant, Glory-Bound Initiate, ...) and "whenever you exert a creature"
    /// observers, which key on `player`.
    CreatureExerted {
        object_id: ObjectId,
        /// The player who chose to exert it. `None` on a legacy event: the
        /// historical shape (an attack exert) never recorded its actor, and no
        /// actor is invented for it - an observer keyed on "you exert" does not
        /// match an event whose actor was not saved.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        player: Option<PlayerId>,
        /// Which exert this was. A legacy event defaults to
        /// [`ExertOrigin::AttackCost`]: attack exert was the only emitter before
        /// activated-ability exert costs were recorded, so that is the saved
        /// fact, not a guess.
        #[serde(default)]
        origin: ExertOrigin,
        /// CR 607.2h: Exact optional attack permission whose cost was paid.
        /// Historical completed events retain their original unbound meaning.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        attack_permission: Option<TriggerDefinitionRef>,
    },
    /// CR 702.154c: A creature enlisted another creature as it attacked. Fires
    /// the linked `TriggerMode::Enlisted` "when you do" trigger and carries the
    /// tapped creature's LKI snapshot for CR 608.2h resolution.
    CreatureEnlisted {
        attacker: ObjectId,
        tapped: ObjectId,
        tapped_snapshot: Box<CostPaidObjectSnapshot>,
    },
    /// CR 701.47c: An amass instruction chose an Army creature. This event is
    /// observational; the resolving ability carries the authoritative
    /// `amassed_army_object` snapshot for later CR 701.47c references.
    ArmyAmassed {
        object_id: ObjectId,
        source_id: ObjectId,
        controller: PlayerId,
    },
    /// CR 701.44b: a permanent explored. Published once, only through
    /// `effects::explore::publish_explored`, once the CR 701.44a branch is
    /// fixed: on an empty library, after a nonland card's disposition settles
    /// (put back, or put into the graveyard after any CR 616.1 choice), or
    /// after a revealed land is delivered. Always
    /// immediately followed by `EffectResolved { kind: Explore }`, the
    /// instruction's completion bookkeeping. Triggers it causes wait until the
    /// explore finishes resolving (CR 603.3). A replaced explore publishes none
    /// (CR 603.2g); the replacement's own explores publish theirs.
    /// `revealed` is the branch the revealed card took, bound at reveal;
    /// `None` means nothing was revealed (an empty library, CR 701.44a).
    Explored {
        /// CR 701.44c + CR 400.7: the exploring incarnation's snapshot —
        /// captured live while that incarnation is on the battlefield, else
        /// its last known information. Always `Some` on the authoritative
        /// event; `None` only on a viewer's copy whose explorer is a hidden
        /// library occurrence for that viewer (CR 400.2 + CR 401.2). Explore
        /// triggers match this snapshot, never the live object at the id.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        explorer: Option<Box<EventObjectSnapshot>>,
        revealed: Option<ExploredCard>,
    },
    /// CR 702.143a: A player foretold a card from their hand.
    Foretold {
        player_id: PlayerId,
        object_id: ObjectId,
    },
    /// CR 702.143d: a card in exile became foretold via an effect (e.g. The
    /// Foretold Soldier "exile it face down. It becomes foretold."). Distinct
    /// from the CR 702.143a foretell special action — it does NOT fire
    /// "whenever you foretell" triggers (CR 702.143c reserves "foretell" for
    /// the special action).
    BecameForetold {
        object_id: ObjectId,
    },
    /// CR 104.3 + CR 704.3: a player left the game by losing, and every reason found for it; never empty.
    PlayerLost {
        player_id: PlayerId,
        reasons: std::collections::BTreeSet<LossReason>,
    },
    MulliganStarted,
    CardsDrawn {
        player_id: PlayerId,
        count: u32,
        /// Display index, set only on the count-only projection a viewer
        /// without private access to the drawer receives (the engine's own
        /// emission leaves it `None`). The index in the drawer's hand, as that
        /// viewer's snapshot lists it, of the single card this event reports
        /// drawn, so the viewer can place the draw without learning which card
        /// it is. `None` when the card is not in the hand at the end of the batch.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        hand_slot: Option<u32>,
    },
    CardDrawn {
        player_id: PlayerId,
        object_id: ObjectId,
        /// Ordinal of this draw within the current turn (1-indexed). Set by
        /// the emitter after incrementing `player.cards_drawn_this_turn`, so
        /// Nth-card draw triggers evaluate against the individual draw event
        /// rather than the final post-batch turn total.
        #[serde(default = "default_nth_in_turn")]
        nth_in_turn: u32,
        /// CR 121.1 + CR 504.1: Ordinal of this draw within the current step
        /// (1-indexed). Set by the emitter to `player.cards_drawn_this_step`
        /// AFTER incrementing for this draw, so the first card drawn in a step
        /// has `nth_in_step == 1`. Used by `TriggerCondition::ExceptFirstDrawInDrawStep`
        /// to suppress the trigger on the draw step's mandatory first draw.
        #[serde(default = "default_nth_in_step")]
        nth_in_step: u32,
    },
    PermanentUntapped {
        object_id: ObjectId,
    },
    /// CR 702.26b: A permanent phased out (status changed to phased out).
    /// `indirect` is true iff this permanent was phased out because a host
    /// it was attached to phased out (CR 702.26g).
    PermanentPhasedOut {
        object_id: ObjectId,
        #[serde(default)]
        indirect: bool,
    },
    /// CR 702.26c: A permanent phased in (status changed to phased in).
    PermanentPhasedIn {
        object_id: ObjectId,
    },
    /// A player phased out. Player phasing is not formally governed by CR 702.26
    /// (which is permanent-only); semantics mirror the permanent rule and are
    /// driven by the small set of card Oracle text that says "you phase out".
    /// While phased out, the player is excluded from targeting, attacking,
    /// damage, and the 0-or-less life SBA.
    PlayerPhasedOut {
        player_id: PlayerId,
    },
    /// A player phased back in (typically at the start of their next turn or
    /// when an `UntilYourNextTurn` duration ends).
    PlayerPhasedIn {
        player_id: PlayerId,
    },
    LandPlayed {
        object_id: ObjectId,
        player_id: PlayerId,
        from_zone: Zone,
        /// CR 607.2a + CR 305.1: Linked ability suppliers for the exiled card
        /// occurrence played as a land.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        linked_exile: Vec<LinkedAbilitySource>,
    },
    StackPushed {
        object_id: ObjectId,
    },
    /// CR 603.2 + CR 603.3d: a triggered ability triggered and reached
    /// placement. `stack_entry: None` = removed during placement (CR 603.3c,
    /// CR 603.3d). `controller` is the ability's controller (CR 603.3a).
    /// `causes` is engine bookkeeping for the observer matcher. The event
    /// stream never carries it (`filter_events_for_viewer`); state carriers do,
    /// redacted per viewer (CR 400.2 + CR 708.5). It is never empty: an
    /// occurrence with no cause record is not emitted.
    AbilityTriggered {
        stack_entry: Option<ObjectId>,
        source_id: ObjectId,
        controller: PlayerId,
        origin: TriggeredAbilityOrigin,
        causes: Vec<GameEvent>,
    },
    StackResolved {
        object_id: ObjectId,
        /// Legacy absence decodes lossily as Resolved, not as evidence of success.
        #[serde(default)]
        outcome: StackResolutionOutcome,
    },
    Discarded {
        player_id: PlayerId,
        object_id: ObjectId,
        /// CR 603.2 + CR 109.5: The spell/ability that caused this discard, if any
        /// (effect- or cost-driven discards). `None` for a player's own
        /// turn-based / hand-size discards. Carried from `ProposedEvent::Discard`
        /// so triggers like "when a spell or ability an opponent controls causes
        /// you to discard this card" can resolve the cause's controller.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        source_id: Option<ObjectId>,
    },
    /// CR 701.17a: a card was milled — the milling player put it from the top of
    /// their library toward their graveyard. Emitted once per card (CR 603.2c),
    /// and emitted even when a replacement rewrote the destination: CR 614.6 says
    /// the modified event is what occurred, and CR 701.17c confirms the card is
    /// still a milled card by letting an effect find it "in the zone it moved to
    /// from the library". `to` is that post-replacement zone, which CR 701.17c
    /// scopes on being public (CR 400.2) — the wire visibility filter reads it.
    Milled {
        /// CR 701.17a: the player whose library the card left.
        player_id: PlayerId,
        /// The milled card.
        object_id: ObjectId,
        /// CR 701.17c: the zone the card actually moved to from the library.
        to: Zone,
    },
    DamageCleared {
        object_id: ObjectId,
    },
    GameOver {
        winner: Option<PlayerId>,
    },
    /// CR 732.2: A mandatory auto-resolution sequence hit the engine's resource
    /// ceiling without settling — a net-progress loop the engine cannot
    /// shortcut (CR 732.2 resolves these by a player-declared iteration count
    /// the engine can't infer). Resolution is paused and priority returned to
    /// the active player. NOT a draw: distinct from CR 104.4b, which requires a
    /// *repeating* state (a true loop is detected separately and ends the game).
    /// `involved` carries the in-flight cascade's distinct stack-source ids for
    /// diagnostics only — never read by game logic.
    ResolutionHalted {
        involved: Vec<ObjectId>,
    },
    /// CR 732.1b + CR 732.2c: marks the start of one committed repetition of a taken shortcut.
    ShortcutRepetition {
        controller: PlayerId,
        repetition: u32,
    },
    DamageDealt {
        source_id: ObjectId,
        target: TargetRef,
        amount: u32,
        is_combat: bool,
        /// CR 120.10: Excess damage beyond lethal for creatures/planeswalkers/battles.
        #[serde(default)]
        excess: u32,
        /// CR 400.7 + CR 608.2h: the incarnation of the object that dealt the
        /// damage. If it leaves the battlefield and returns before a trigger
        /// that reads "that creature's controller" resolves (a blink), the
        /// returned permanent is a new object; this names the one that dealt
        /// the damage. `None` on legacy events and for a source with no live
        /// object.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        source_incarnation: Option<u64>,
        /// CR 400.7 + CR 608.2h: the incarnation of the object that was dealt
        /// damage when `target` is `TargetRef::Object(_)`. If the damaged
        /// creature is blinked and dealt an identical hit by the same source
        /// before an earlier recipient-sourced trigger (e.g., Pain for All,
        /// Arcbond) resolves, this distinguishes the original damaged
        /// incarnation from the later one. `None` for player targets and on
        /// legacy events.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        target_incarnation: Option<u64>,
    },
    /// CR 615: Damage was prevented (by a prevention shield or protection).
    /// Enables "when damage is prevented" triggers.
    DamagePrevented {
        source_id: ObjectId,
        target: TargetRef,
        amount: u32,
    },
    SpellCountered {
        object_id: ObjectId,
        countered_by: ObjectId,
        /// CR 109.5: "you control" on counter triggers refers to the countering
        /// spell or ability's controller, not necessarily the source object's
        /// current controller.
        countered_by_controller: PlayerId,
    },
    /// CR 601.2 + CR 733.1: casting a spell was reversed before it finished. The
    /// spell returns to the zone it came from, and (CR 733.1) no abilities trigger
    /// and no effects apply as a result of the undone action.
    SpellCastCancelled {
        player_id: PlayerId,
        object_id: ObjectId,
        /// CR 733.1: the cast's origin zone at rollback (hand, graveyard for a flashback cast, exile, command zone, library).
        /// The enclosing effect may move the card afterward, so the resulting state says where it ends up.
        /// `None` for a copy created outside the game (CR 707.13): outside the game
        /// is not a zone (CR 400.11), so there is nowhere for it to return to.
        returned_to: Option<Zone>,
    },
    CounterAdded {
        object_id: ObjectId,
        counter_type: CounterType,
        count: u32,
        // CR 122.1 + CR 603.2c: the player who put the counters, so "whenever
        // you/an opponent put one or more counters" triggers can gate on the
        // actor. Defaults to `PlayerId(0)` on pre-field serialized fixtures.
        #[serde(default)]
        actor: PlayerId,
        /// CR 608.2c + CR 603.2c: how many events of the instruction that put the
        /// counters precede this one, so two placements of one resolution that came
        /// from different instructions are two events ("Whenever you put one or more
        /// counters on a creature" triggers once for each) while placements of one
        /// instruction are one simultaneous event. `None` when no watched instruction
        /// was open at the emit site, or the placement was made inside a counted
        /// repeat; such placements are indistinguishable and group together.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        instruction_lead: Option<InstructionLead>,
    },
    /// CR 714.2 + CR 608.2p: A Saga's chapter ability finished resolving.
    ///
    /// CR 608.2p is the rule this event exists to serve: once every resolution
    /// step is completed, abilities that trigger on that ability resolving
    /// trigger. Nothing else on the bus reports that moment for a chapter
    /// ability.
    ///
    /// A chapter ability is not a distinct AST concept — CR 714.2b defines a
    /// chapter symbol as a lore-counter threshold trigger on the Saga itself.
    /// This event is the resolution half of that ability's lifecycle, which
    /// nothing else on the bus reports: `StackResolved` is emitted for fizzles
    /// and failed intervening-ifs too, and carries the stack entry id rather
    /// than the Saga.
    ///
    /// `chapter` and `final_chapter` are captured BEFORE the chapter ability
    /// executes, because a chapter ability may remove its own Saga from the
    /// battlefield as its effect (Fable of the Mirror-Breaker III), and CR 714.4
    /// sacrifices it as soon as the ability leaves the stack — after which
    /// neither number could be re-derived.
    SagaChapterAbilityResolved {
        /// CR 400.7 + CR 113.7a: The exact Saga incarnation whose chapter ability
        /// resolved, with the characteristics it had when the ability triggered.
        ///
        /// The trigger's own source context, not a raw `ObjectId`, for the same
        /// reason `ConniveSubject` carries a snapshot: a chapter ability already
        /// on the stack still resolves after its Saga leaves and re-enters, and
        /// the re-entered permanent can occupy the same storage id. A bare id
        /// would let an observer's "that Saga" bind to the NEW incarnation and
        /// read its mana value (CR 202.3); suppressing the event instead would
        /// lose an occurrence that genuinely resolved. Carrying the context does
        /// neither — `identity.reference` pins the incarnation and `lki` answers
        /// every characteristic an observer can ask about.
        saga: Box<TriggerSourceContext>,
        /// CR 109.5: controller of the resolved chapter ability.
        controller: PlayerId,
        /// CR 714.2b: the chapter number (lore threshold) that resolved.
        chapter: u32,
        /// CR 714.2d: the greatest chapter number among this Saga's chapter
        /// abilities. Per CR 714.2e, `chapter == final_chapter` is exactly what
        /// makes this the Saga's *final* chapter ability.
        final_chapter: u32,
    },
    /// Digital-only Alchemy (no CR entry): a card's intensity increased by
    /// `amount`. Emitted per affected card so consumers (triggers that watch for
    /// intensifying, frontend animation) can see exactly which cards changed.
    ObjectIntensified {
        object_id: ObjectId,
        amount: u32,
    },
    /// CR 702.100b: A creature evolved because one or more +1/+1 counters were
    /// put on it as a result of its evolve ability resolving.
    Evolved {
        object_id: ObjectId,
    },
    /// Un-card gesture (no CR entry): `player` performed `tell` from the
    /// Un-actions menu. Drives client animations and opens Gotcha windows.
    UnTellPerformed {
        player: PlayerId,
        tell: super::un_actions::UnTell,
    },
    /// Un-card speech (no CR entry): `player` said `phrase` aloud to pay an
    /// `AbilityCost::SayPhrase`. Drives client animations.
    PhraseSaid {
        player: PlayerId,
        phrase: String,
    },
    /// Un-card Gotcha (no CR entry): `player` called "Gotcha!" for the Gotcha
    /// ability on `source` (exact occurrence), naming `returns` (exact card
    /// occurrence) as the card to return. Consumed by `TriggerMode::GotchaSaid` —
    /// the "When you do" reflexive trigger.
    GotchaSaid {
        player: PlayerId,
        source: ObjectIdentityBinding,
        returns: ObjectIdentityBinding,
    },
    /// Un-card touch (no CR entry): `player` touched `object_id` (the client
    /// reports the player's cursor entering the card). Consumed by
    /// `TriggerMode::Touched` — "Whenever a player's skin or fingernail touches
    /// this creature" (Vile Bile).
    ObjectTouched {
        player: PlayerId,
        object_id: ObjectId,
    },
    CounterRemoved {
        object_id: ObjectId,
        counter_type: CounterType,
        count: u32,
        /// CR 608.2c + CR 603.2c: how many events of the instruction that
        /// removed the counters precede this one, so two removals of one
        /// resolution that came from different instructions are two events
        /// ("Whenever one or more counters are removed" triggers once for each)
        /// while removals of one instruction are one simultaneous event. `None`
        /// when no watched instruction was open at the emit site; such removals
        /// are indistinguishable and group together.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        instruction_lead: Option<InstructionLead>,
    },
    TokenCreated {
        object_id: ObjectId,
        name: String,
        /// CR 111.1: the object id of the ability/spell that created this token
        /// (the creating effect's `source_id`). Lets consumers attribute a token
        /// to its creator — e.g. "destroy all OTHER creatures" sparing only the
        /// tokens the resolving spell itself made, distinct from tokens a
        /// replacement effect produced during the same resolution.
        source_id: ObjectId,
    },
    /// Digital-only: A card was conjured from outside the game into a zone.
    ObjectConjured {
        object_id: ObjectId,
        name: String,
    },
    /// CR 707.13: A copy of a card was created from its NAME rather than from an
    /// object in a zone (Garth One-Eye). Separate from `ObjectConjured` because
    /// the product is a copy, not a card: CR 704.5e sweeps it out of any zone but
    /// the stack and the battlefield, and the log must not call it a conjure.
    CardCopyCreated {
        object_id: ObjectId,
        name: String,
    },
    CreatureDestroyed {
        object_id: ObjectId,
        /// CR 701.8a: the object whose destroy instruction destroyed it (the
        /// resolving spell or ability's source); `None` for a state-based
        /// destruction from lethal or deathtouch damage (CR 704.5g / CR 704.5h).
        /// `#[serde(default)]` keeps events from peers that predate the field
        /// readable.
        #[serde(default)]
        source_id: Option<ObjectId>,
        /// CR 400.7 + CR 603.10a: the incarnation that left the battlefield in
        /// this destruction, read from its battlefield departure row when the
        /// event is published. A destroy trigger reads that row even if the
        /// object has since moved again (Come Back Wrong returns it as a new
        /// object). `None` when the permanent did not leave, or on legacy
        /// events. Build it with [`GameEvent::creature_destroyed`].
        #[serde(default, skip_serializing_if = "Option::is_none")]
        incarnation: Option<u64>,
    },
    PermanentSacrificed {
        object_id: ObjectId,
        player_id: PlayerId,
        /// CR 400.7 + CR 603.10a: the incarnation that left the battlefield in
        /// this sacrifice, read as for `CreatureDestroyed::incarnation`. Build
        /// it with [`GameEvent::permanent_sacrificed`].
        #[serde(default, skip_serializing_if = "Option::is_none")]
        incarnation: Option<u64>,
    },
    /// CR 613.1b: A continuous effect changed an object's controller in layer 2.
    ControllerChanged {
        object_id: ObjectId,
        old_controller: PlayerId,
        new_controller: PlayerId,
        /// CR 603.10 + CR 603.10d: the immediately-before authority that
        /// look-back control-change triggers read. Absent on a pre-change
        /// payload, which decodes to `Unrecorded` and authorizes nothing.
        #[serde(default, skip_serializing_if = "ControlChangeEvidence::is_unrecorded")]
        evidence: ControlChangeEvidence,
    },
    EffectResolved {
        kind: EffectKind,
        /// The raw storage id of the effect's source. Retained as the compatibility and
        /// trigger-index key, but it is NOT the candidate authority for an event whose
        /// subject can leave or be replaced — see `subject`.
        source_id: ObjectId,
        /// CR 400.7 + CR 608.2b: the identity-exact projection of the object this effect
        /// happened *to*, frozen at the instruction that caused it.
        ///
        /// `None` for ordinary completions, whose observers do not interrogate a subject.
        /// `Some` for Connive (CR 701.50a), Attach, RevealUntil and GiveControl. For Connive
        /// the conniver may leave the battlefield — or return as a new incarnation at the
        /// same `source_id` — before the completion event's triggers are matched.
        /// `targeting::extract_source_from_event` treats the subject as the event's named
        /// object (CR 608.2k). Boxed to keep `GameEvent`'s size down.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        subject: Option<Box<EventObjectSnapshot>>,
    },
    /// CR 701.3a + CR 603.2e: An Aura, Equipment, or Fortification became attached
    /// to an object or player.
    Attached {
        attachment_id: ObjectId,
        target: TargetRef,
    },
    /// CR 701.3d: An Aura, Equipment, or Fortification became unattached from
    /// the object or player it was attached to.
    Unattached {
        attachment_id: ObjectId,
        old_target: TargetRef,
    },
    /// CR 109.5 + CR 116.2c: the player meant by "you" took the special action
    /// of paying the printed termination cost, ending the effect. CR 116.1: the
    /// action does not use the stack, so this event records a completed state
    /// change rather than something that can be responded to.
    ///
    /// `group` names every `TransientContinuousEffect` the creating resolution
    /// installed (see `EndEffectPermission`); `source_id` is the object whose
    /// resolution installed them.
    ContinuousEffectEnded {
        group: crate::types::game_state::EndEffectGroupId,
        source_id: ObjectId,
        player: PlayerId,
    },
    AttackersDeclared {
        attacker_ids: Vec<ObjectId>,
        defending_player: PlayerId,
        /// Per-attacker targets — parallel to attacker_ids, same length and order.
        #[serde(default)]
        attacks: Vec<(ObjectId, crate::game::combat::AttackTarget)>,
        /// CR 508.1a + CR 603.4: declaration-time characteristics for the
        /// exact attackers in this event, used by event-scoped trigger checks.
        #[serde(default)]
        declaration_records: Vec<crate::types::game_state::AttackDeclarationRecord>,
    },
    BlockersDeclared {
        assignments: Vec<(ObjectId, ObjectId)>,
        /// CR 400.7 + CR 509.3a: the exact blocker incarnation for each
        /// assignment, parallel to `assignments`. Legacy and synthetic events
        /// may leave this empty; those callers retain the bare-id fallback.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        blocker_incarnations: Vec<Option<u64>>,
    },
    /// CR 509.3c + CR 509.3e: An attacker-side becomes-blocked occurrence whose
    /// referent is the ATTACKER. Raw form: an effect or an entering blocker
    /// changed an unblocked attacker into a blocked attacker (the CR 509.3c
    /// first transition; only the bare form consumes it). Narrowed form: a
    /// `BecomesBlocked` trigger's CR 509.3e blocker-count crossing, emitted by
    /// the matcher as the firing's context.
    /// CR 509.3d + CR 509.4: It carries no blocker identity and never fires
    /// qualified "becomes blocked by" or blocker-side "blocks" abilities; an
    /// entering blocker supplies a separate per-creature event below.
    #[serde(alias = "AttackerBecameBlockedByEffect")]
    AttackerBecameBlocked {
        attacker: ObjectId,
        /// CR 400.7 + CR 608.2k: the attacker's incarnation when it became
        /// blocked, stamped by the emitter. `None` on legacy events, which
        /// cannot discriminate a later object at the same id.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        attacker_incarnation: Option<u64>,
    },
    /// CR 509.3d: An attacker-side, qualified `BecomesBlocked` or
    /// `BlocksOrBecomesBlocked` occurrence, from declaration or an entering
    /// blocker. The explicit pair preserves "that creature" context orientation.
    /// CR 509.4: This event never claims that the entering blocker itself blocked.
    AttackerBecameBlockedByFilteredBlocker {
        attacker: ObjectId,
        blocker: ObjectId,
    },
    /// CR 508.1h + CR 509.1d: The aggregate combat tax was paid; the declaration
    /// proceeds with every declared creature intact.
    CombatTaxPaid {
        player: PlayerId,
        total_mana_value: u32,
    },
    /// CR 508.1d + CR 509.1c: The combat tax was declined; the listed taxed
    /// creatures have been dropped from the declaration before it completes.
    CombatTaxDeclined {
        player: PlayerId,
        dropped: Vec<ObjectId>,
    },
    BecomesTarget {
        target: TargetRef,
        source_id: ObjectId,
        source_controller: PlayerId,
        /// CR 115.1 + CR 113.8: which stack object announced the target.
        /// `None` on events built before this was recorded (legacy saves, and
        /// hand-built test events): readers fall back to the object authority
        /// on `source_id`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        targeter: Option<Targeter>,
    },
    /// CR 702.122b + CR 702.122e: the crew ability resolved. The creatures
    /// paid the cost even if the original Vehicle is no longer present.
    VehicleCrewed {
        /// Present only on success. Payer triggers use the separate source pin.
        vehicle_id: Option<ObjectId>,
        /// CR 400.7 + CR 702.26d: the Vehicle whose crew ability was activated.
        /// Only historical events may lack this evidence.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        source: Option<ObjectIncarnationRef>,
        creatures: Vec<ObjectId>,
    },
    /// CR 702.184a: A Spacecraft's station ability resolved.
    /// Fires the `TriggerMode::Stationed` event for triggers on the Spacecraft
    /// that care about the act of being stationed. Carries the tapped creature
    /// and the number of counters added so downstream consumers (logs, future
    /// "whenever ~ is stationed by a creature with X" triggers) can see the
    /// inputs without re-deriving them.
    Stationed {
        spacecraft_id: ObjectId,
        creature_id: ObjectId,
        counters_added: u32,
    },
    /// CR 702.171b + CR 702.171c: only a present permanent can become saddled.
    /// The payer list survives its absence. An effect-granted saddle has no payers.
    Saddled {
        /// Present only on success. Payer triggers use the separate source pin.
        mount_id: Option<ObjectId>,
        /// CR 400.7 + CR 702.26d: the Mount that was saddled or whose saddle ability was activated.
        /// Only historical events may lack this evidence.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        source: Option<ObjectIncarnationRef>,
        creatures: Vec<ObjectId>,
    },
    ReplacementApplied {
        source_id: ObjectId,
        event_type: String,
    },
    Transformed {
        object_id: ObjectId,
    },
    /// CR 710.4: A Kamigawa flip permanent was flipped to its alternative face.
    /// Distinct from `Transformed` — CR 701.27a restricts transforming to
    /// double-faced permanents, and CR 710.1c keeps a flipped permanent's color
    /// and mana cost unchanged where transforming swaps them. Drives the game
    /// log and the public-state/frontend re-render. No printed card triggers on
    /// a permanent flipping, so this event dispatches no trigger key.
    Flipped {
        object_id: ObjectId,
    },
    /// Digital-only Specialize: a permanent became a color-specific specialized face.
    Specialized {
        object_id: ObjectId,
        color: crate::types::mana::ManaColor,
    },
    DayNightChanged {
        new_state: String,
        /// CR 731.1a: the designation the game lost. `None` when the game gained
        /// its first designation (CR 731.1 + CR 702.145d + CR 702.145g).
        /// `day_night::set_designation` emits nothing for an unchanged designation,
        /// so `Some(_)` always represents a change from one designation to the other.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        previous: Option<crate::types::game_state::DayNight>,
    },
    TurnedFaceUp {
        object_id: ObjectId,
        /// CR 400.7 + CR 608.2h: the permanent's battlefield incarnation at the
        /// instant it was turned face up, so a trigger referencing "that creature"
        /// (e.g., Pyrotechnic Performer) resolves departed or blinked LKI for the
        /// turned-up incarnation rather than a later object sharing `object_id`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        incarnation: Option<u64>,
        /// CR 109.2: the zone the object occupied when turned face up
        /// (`Zone::Battlefield` for permanents, `Zone::Exile` for Clone Shell /
        /// The Creation of Avacyn, `Zone::Command` for hidden-agenda conspiracies).
        /// Only `Zone::Battlefield` occurrences satisfy "whenever a permanent /
        /// creature is turned face up" triggers.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        zone: Option<Zone>,
    },
    /// CR 701.27b: A face-up permanent was turned face down by a resolving effect
    /// (Cyber Conversion). Distinct from `Transformed` — turning face down and
    /// transforming are different game actions, so a "whenever a permanent is
    /// turned face down" trigger must observe THIS event, not `Transformed`.
    /// Drives the game log and the public-state/frontend re-render.
    TurnedFaceDown {
        object_id: ObjectId,
    },
    CardsRevealed {
        player: PlayerId,
        #[serde(default)]
        card_ids: Vec<ObjectId>,
        card_names: Vec<String>,
        /// CR 400.7 + CR 701.20a/d: the exact occurrence of each card at the
        /// instant it was disclosed ([`GameState::disclosed_occurrences`]). The
        /// action-boundary knowledge finalizer binds viewer knowledge to these,
        /// never to whatever later occurrence reuses the storage id, so a card
        /// reordered after its reveal in the same action stays hidden. Engine
        /// bookkeeping: `filter_events_for_viewer` strips it. Empty on legacy
        /// events, which then disclose nothing durable.
        ///
        /// [`GameState::disclosed_occurrences`]: crate::types::game_state::GameState::disclosed_occurrences
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        occurrences: Vec<ObjectIncarnationRef>,
    },
    /// CR 101.4 + CR 608.2c: Secretly-chosen numbers were published by a reveal
    /// instruction ("then all players reveal those numbers simultaneously" —
    /// Wheel of Misfortune). One event carries every number published by the
    /// single instruction, because the card reveals them SIMULTANEOUSLY; a
    /// per-player event would imply an ordering the rules do not have.
    ///
    /// Distinct from `CardsRevealed`, which is CR 701.20 (showing a card). This
    /// is the game log's and the frontend's view of the secret→public
    /// transition that `game::visibility` enforces on
    /// `ChosenAttribute::RevealedNumber`.
    ChosenNumbersRevealed {
        /// Each revealing player and the number they had chosen, in APNAP order.
        numbers: Vec<(PlayerId, u32)>,
    },
    CombatDamageDealtToPlayer {
        player_id: PlayerId,
        /// CR 120.1 + CR 510.2: Per-source combat damage amounts for this
        /// specific combat damage step. Using step-local amounts instead of a
        /// bare `Vec<ObjectId>` prevents double-strike / extra-combat inflation
        /// in `matching_damage_done_once_by_controller_event`: each
        /// `apply_combat_damage` call produces exactly one event per player with
        /// the amounts from that step only.
        ///
        /// Migration note: this field replaces the former `source_ids:
        /// Vec<ObjectId>`. `#[serde(default)]` keeps deserialization of older
        /// persisted state infallible, but an old-format event (a game persisted
        /// mid-combat-damage-trigger by a pre-rename binary and restored after an
        /// upgrade) decodes to an empty set — the legacy `source_ids` array is
        /// dropped. This is acceptable: the event is transient (produced and
        /// consumed within one combat-damage step), the window is the rare
        /// mid-trigger save across a server upgrade, and it degrades to "no
        /// matching sources" rather than crashing. The old format carried no
        /// amounts, so no migration shim could recover `total_damage` regardless.
        #[serde(default)]
        source_amounts: Vec<(ObjectId, u32)>,
        /// CR 120.1: Total actual damage dealt to this player in this combat
        /// damage step — the sum of all `source_amounts` entries.
        #[serde(default)]
        total_damage: u32,
        /// CR 400.7 + CR 608.2h: the incarnation of each `source_amounts`
        /// source as it dealt the damage, carried into the per-source
        /// `DamageDealt` a trigger records. Empty on legacy events.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        source_incarnations: Vec<crate::types::identifiers::ObjectIncarnationRef>,
    },
    PlayerEliminated {
        player_id: PlayerId,
    },
    CrimeCommitted {
        player_id: PlayerId,
    },
    Cycled {
        player_id: PlayerId,
        object_id: ObjectId,
    },
    PlayerPerformedAction {
        player_id: PlayerId,
        action: PlayerActionKind,
        /// CR 701.22a: For `PlayerActionKind::Scry`, the effective number of
        /// cards looked at — the requested amount clamped to library size.
        /// This is the PER-EVENT provenance for "the number of cards looked
        /// at while scrying this way" (Elrond, Master of Healing →
        /// `QuantityRef::TriggeringScryLookCount`): each queued "whenever you
        /// scry" trigger preserves its own event through target selection and
        /// stack resolution (`PendingTriggerContext`), so two scries with
        /// different look counts in one resolution keep distinct values —
        /// a global scalar could be overwritten before the queued triggers
        /// are constructed. `None` for actions without a magnitude.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        look_count: Option<u32>,
        /// CR 701.22a + CR 701.22d: Number of cards put on the bottom as the
        /// completed scry's controller chose. `Some(0)` distinguishes a
        /// completed nonzero scry that left every looked-at card on top.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        scry_bottom_count: Option<u32>,
        /// CR 701.22a: Number of cards the player kept on top during a
        /// completed scry. This is presentation data paired with the bottom
        /// count; it lets observers display the public outcome without
        /// reconstructing it from hidden-zone data.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        scry_top_count: Option<u32>,
    },
    /// Engine-authored diagnostic for top-card predicate
    /// guesses. This is intentionally a log/debug event rather than rules input:
    /// `ChooseOption` remains the authoritative action, while this records
    /// which predicate AI or a human guessed.
    CardPredicateGuessMade {
        player_id: PlayerId,
        source_id: Option<ObjectId>,
        choice: String,
    },
    /// Log-only narration that `player_id` faced a dilemma, published once the
    /// announcement that faced it has reached the stack (CR 601.2i / CR 602.2b /
    /// CR 603.3b + CR 733.1: an announcement that is undone is not a completed
    /// choice). It is not rules input and never matches a trigger: the
    /// trigger-visible event is `PlayerPerformedAction { FaceDilemma }`, emitted
    /// at the mode choice and excluded from the game log so this placement-time
    /// event is the only narration of the dilemma.
    FaceDilemmaPlaced {
        player_id: PlayerId,
    },
    /// CR 608.2d: A player chose a card name as an instruction resolved
    /// ("Choose a nonland card name" — Brain Pry). Chosen names are public, so
    /// this carries the name for the game log and the frontend rather than
    /// leaving it only on the source's `ChosenAttribute::CardName`.
    CardNamed {
        player_id: PlayerId,
        source_id: Option<ObjectId>,
        name: String,
    },
    /// CR 701.19a: Regeneration shield — consumed on use, expires at cleanup.
    Regenerated {
        object_id: ObjectId,
    },
    /// CR 701.60a: A creature was suspected.
    CreatureSuspected {
        object_id: ObjectId,
    },
    /// CR 701.60a: A creature is no longer suspected — the un-designation
    /// transition. Emitted only when the toggle actually flips (idempotent
    /// resolver). Mirrors `BecameUnprepared`.
    CreatureNoLongerSuspected {
        object_id: ObjectId,
    },
    /// CR 701.35a: A permanent was detained — until the detaining player's next
    /// turn it can't attack or block and its activated abilities can't be
    /// activated. Display-relevant for mana sources: detaining a mana dork
    /// makes its mana ability un-activatable.
    Detained {
        object_id: ObjectId,
    },
    /// CR 702.xxx: Prepare (Strixhaven) — a creature became prepared.
    /// Emitted only when the toggle actually flips (idempotent resolvers).
    /// Assign when WotC publishes SOS CR update.
    BecamePrepared {
        object_id: ObjectId,
    },
    /// CR 702.xxx: Prepare (Strixhaven) — a creature became unprepared.
    /// Emitted only when the toggle actually flips (idempotent resolvers).
    /// Assign when WotC publishes SOS CR update.
    BecameUnprepared {
        object_id: ObjectId,
    },
    /// CR 719.3b: A Case enchantment became solved.
    CaseSolved {
        object_id: ObjectId,
    },
    /// CR 716.2a: A Class enchantment gained a new level.
    ClassLevelGained {
        object_id: ObjectId,
        level: u8,
    },
    /// CR 725: A player became the monarch.
    MonarchChanged {
        player_id: PlayerId,
    },
    /// CR 702.131b: A player gained the city's blessing (Ascend).
    CityBlessingGained {
        player_id: PlayerId,
    },
    /// A player gained an enduring story.
    EnduringStoryGained {
        player_id: PlayerId,
    },
    /// CR 706: A die was rolled. `result` is `None` when the roll has no numeric
    /// face value — the symbolic planar die (CR 901.9d / CR 706.7): the
    /// `RolledDie` trigger still fires, but numeric-result consumers ignore it.
    DieRolled {
        player_id: PlayerId,
        sides: u8,
        result: Option<u8>,
        /// CR 614.1c + CR 614.12 + CR 113.6 + CR 603.10: the entrant whose as-enters
        /// replacement made this roll before its entry happened. Its abilities do not
        /// function yet, so it alone is not an observer of this event. `None` for
        /// every other roll. CR 603.2 + CR 603.10: the roll's observers are collected
        /// when it is rolled, with the battlefield as it is then, and placed with its
        /// entry; every other scan refuses a stamped roll.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pre_entry_source: Option<ObjectId>,
    },
    /// CR 706.6: A die roll ignored by a replacement (Barbarian Class, Pixie
    /// Guide, Wyll) — the NATURAL value, before any modifier (modifiers never
    /// touch an ignored roll). Display mirror ONLY: it must never be read as
    /// a roll by triggers, results tables, aggregates, snapshots, or AI —
    /// an ignored roll "is considered to have never happened". Emitted
    /// alongside the survivors so the UI can show what the lowest roll was.
    DieRollIgnored {
        player_id: PlayerId,
        sides: u8,
        result: u8,
    },
    /// CR 103.1 / CR 706: The game-1 starting-player roll-off, emitted as one
    /// authoritative structured event so the contest can be rendered round by
    /// round (including tie rerolls) with no downstream re-derivation. `rounds`
    /// preserves the round boundaries the engine computes; `winner` is the roll
    /// winner (unique max of the final round, or the lowest-seat fallback when
    /// tied at the reroll cap), who chooses who takes the first turn (CR 103.1);
    /// under shared team turns the choice passes to that seat's side
    /// representative (CR 103.1a). Replaces the prior
    /// flat per-roll `DieRolled` batch on the starting-player contest path; in-game
    /// die rolls still emit `DieRolled`.
    StartingPlayerContest {
        rounds: Vec<ContestRound>,
        winner: PlayerId,
    },
    /// CR 705: A coin was flipped.
    CoinFlipped {
        player_id: PlayerId,
        won: bool,
    },
    /// CR 701.54: The Ring tempted a player.
    RingTemptsYou {
        player_id: PlayerId,
        /// CR 701.54a + CR 701.54d: the Ring-bearer chosen as part of THIS
        /// temptation (None when the player controlled no creatures, so no
        /// choice happened). The temptation's actions complete before the
        /// "whenever the Ring tempts you" event occurs, so the event carries
        /// the completed choice and both CR 603.4 checks of a bearer-dependent
        /// intervening-if read this immutable record, never the mutable
        /// `state.ring_bearer` designation.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        chosen_bearer: Option<ObjectId>,
    },
    /// CR 309.4c: A player moved their venture marker into a dungeon room.
    RoomEntered {
        player_id: PlayerId,
        dungeon: crate::game::dungeon::DungeonId,
        room_index: u8,
        room_name: String,
    },
    /// CR 709.5h-i: A Room permanent was given an unlocked designation.
    RoomDoorUnlocked {
        player_id: PlayerId,
        object_id: ObjectId,
        door: crate::game::game_object::RoomDoor,
        fully_unlocked: bool,
    },
    /// CR 702.170c-d: A card in exile became plotted for the specified player.
    BecomesPlotted {
        object_id: ObjectId,
        player_id: PlayerId,
    },
    /// CR 309.7: A player completed a dungeon (removed from game).
    DungeonCompleted {
        player_id: PlayerId,
        dungeon: crate::game::dungeon::DungeonId,
    },
    /// CR 701.31 / CR 901.11: The planar controller planeswalked — the active
    /// plane/phenomenon (`from`) is put on the bottom of the planar deck face
    /// down and the new top card (`to`) is turned face up.
    Planeswalked {
        player_id: PlayerId,
        from: Option<ObjectId>,
        to: Option<ObjectId>,
    },
    /// CR 311.7 / CR 901.9b: Chaos ensued — the active plane's chaos-triggered
    /// ability triggers.
    ChaosEnsued {
        plane_id: ObjectId,
    },
    /// CR 901.9: The planar die was rolled, landing on the given face.
    PlanarDieRolled {
        player_id: PlayerId,
        face: crate::game::planechase::PlanarDieFace,
    },
    /// CR 904.9 / CR 701.32b: A scheme was set in motion (turned face up in the
    /// command zone). Fires "When you set this scheme in motion" (SetInMotion).
    SchemeSetInMotion {
        player_id: PlayerId,
        scheme_id: ObjectId,
    },
    /// CR 701.33b / CR 904.10: A scheme was abandoned (turned face down and put
    /// on the bottom of its owner's scheme deck).
    SchemeAbandoned {
        player_id: PlayerId,
        scheme_id: ObjectId,
    },
    /// CR 726.2: A player took the initiative.
    InitiativeTaken {
        player_id: PlayerId,
    },
    /// CR 701.51c: An Attraction was opened onto the battlefield.
    AttractionOpened {
        player_id: PlayerId,
        object_id: ObjectId,
    },
    /// Unstable Contraptions: a Contraption was assembled from a player's
    /// supplementary Contraption deck onto a sprocket.
    ContraptionAssembled {
        player_id: PlayerId,
        object_id: ObjectId,
        sprocket: u8,
    },
    StickerPlaced {
        player_id: PlayerId,
        object_id: ObjectId,
        kind: StickerKind,
    },
    /// CR 701.52: The active player rolled to visit their Attractions.
    ///
    /// CR 701.52a specifies ONE roll-to-visit turn-based action, so this event
    /// is emitted ONCE per action even when a CR 706.6 count-raising replacement
    /// (Barbarian Class, Pixie Guide, Wyll) leaves more than one surviving die.
    /// `rolls` therefore carries every SURVIVING result, in roll order — an
    /// ignored roll never happened (CR 706.6) and never appears here. Visiting
    /// is still decided per result (`AttractionVisited`, one per visit).
    AttractionsRolledToVisit {
        player_id: PlayerId,
        rolls: Vec<u8>,
    },
    /// CR 701.52a + CR 702.159a: A specific Attraction was visited this roll.
    AttractionVisited {
        player_id: PlayerId,
        roll: u8,
        attraction_id: ObjectId,
    },
    /// Unstable Contraptions: a specific Contraption on a sprocket was
    /// cranked. `TriggerMode::CrankContraption` listens to this event.
    ContraptionCranked {
        player_id: PlayerId,
        sprocket: u8,
        contraption_id: ObjectId,
    },
    /// Avatar crossover: A firebending ability resolved and produced mana.
    Firebend {
        source_id: ObjectId,
        controller: PlayerId,
    },
    /// Avatar crossover: A permanent or spell was airbent (exiled with alt-cast permission).
    Airbend {
        source_id: ObjectId,
        controller: PlayerId,
    },
    /// Avatar crossover: A land was earthbent (animated with counters + return trigger).
    Earthbend {
        source_id: ObjectId,
        controller: PlayerId,
    },
    /// Avatar crossover: A waterbend cost was paid (tap-to-pay for generic mana).
    Waterbend {
        source_id: ObjectId,
        controller: PlayerId,
    },
    /// CR 702.139a: Companion revealed at game start.
    CompanionRevealed {
        player: PlayerId,
        card_name: String,
    },
    /// CR 702.139a: Companion moved to hand via {3} special action.
    CompanionMovedToHand {
        player: PlayerId,
        card_name: String,
    },
    /// CR 702.49a: A ninjutsu-family ability was activated (ninjutsu, commander ninjutsu, sneak).
    /// This is a special action, not an activated ability on the stack, so it does not fire
    /// AbilityActivated. Enables "whenever you activate a ninjutsu ability" triggers.
    NinjutsuActivated {
        player_id: PlayerId,
        source_id: ObjectId,
    },

    /// CR 702.107a + CR 702.142b + CR 702.177a: A keyword ability was activated.
    /// Emitted alongside `AbilityActivated` when the activated ability has a recognized
    /// `ability_tag`. `is_mana_ability` is `true` only for exhaust mana abilities; it is
    /// always `false` for boast and outlast activations. Parameterized to avoid per-keyword
    /// variant proliferation (boast, exhaust, outlast share identical event structure).
    KeywordAbilityActivated {
        ability_tag: AbilityTag,
        player_id: PlayerId,
        source_id: ObjectId,
        is_mana_ability: bool,
    },

    /// CR 702.110b + CR 603.10a + CR 400.7: A creature exploited another
    /// creature. `exploiter` identifies the actor, while `record` preserves the
    /// sacrificed victim's exact pre-departure characteristics for later
    /// trigger matching after the victim has become a new object.
    CreatureExploited {
        exploiter: ObjectId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        exploiter_incarnation: Option<u64>,
        sacrificed: ObjectId,
        record: Box<ZoneChangeRecord>,
    },
    /// CR 122.1: A player's energy counter total changed.
    EnergyChanged {
        player: PlayerId,
        delta: i32,
    },
    /// CR 702.179: A player's speed changed.
    SpeedChanged {
        player: PlayerId,
        old_speed: Option<u8>,
        new_speed: Option<u8>,
    },
    /// CR 122.1: A player counter (poison, experience, rad, ticket, etc.) changed.
    PlayerCounterChanged {
        player: PlayerId,
        counter_kind: PlayerCounterKind,
        delta: i32,
    },
    /// CR 700.14: Mana was spent on a spell cast, updating the cumulative total this turn.
    ManaExpended {
        player_id: PlayerId,
        amount_spent: u32,
        new_cumulative: u32,
    },
    /// Eye to Eye / Mouth to Mouth: the real-time contest between `participants`
    /// (controller first) has begun. See `types::contest`.
    PhysicalContestStarted {
        kind: crate::types::contest::ContestKind,
        participants: [PlayerId; 2],
    },
    /// The contest reached a terminal state and its result was applied to the
    /// game exactly once. `result` distinguishes a decided win, a tie, and a
    /// technical cancellation.
    PhysicalContestResolved {
        kind: crate::types::contest::ContestKind,
        participants: [PlayerId; 2],
        result: crate::types::contest::ContestResult,
    },
    /// CR 701.30: A clash occurred between two players.
    Clash {
        controller: PlayerId,
        opponent: PlayerId,
        controller_mana_value: Option<u32>,
        opponent_mana_value: Option<u32>,
        result: ClashResult,
    },
    /// CR 701.38a: A player cast a single vote in a Council's-dilemma
    /// resolution. One event per vote (so a player with multiple votes
    /// produces multiple events). `choice` is the lowercase canonical
    /// option name from `Effect::Vote.choices`.
    VoteCast {
        voter: PlayerId,
        choice: String,
        source_id: ObjectId,
    },
    /// CR 701.38: All voters have voted. Emitted before the per-choice tally
    /// sub-effects fire. `tallies` is `(choice, count)` pairs in `options`
    /// declaration order.
    VoteResolved {
        source_id: ObjectId,
        tallies: Vec<(String, u32)>,
    },
    /// Effective characteristic readings, not a replacement for rules observations.
    PowerToughnessChanged {
        object_id: ObjectId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        incarnation: Option<u64>,
        #[serde(default)]
        kind: PowerToughnessChangeKind,
        power: i32,
        toughness: i32,
        power_delta: i64,
        toughness_delta: i64,
    },
    /// CR 702.85a: Cascade exiled the entire library (or whatever remained
    /// after replacement effects) without finding a nonland card with
    /// `mana_value < source_mv`. Emitted before the bottom-shuffle so the
    /// log/UI can announce the miss without inferring it from absence.
    CascadeMissed {
        controller: PlayerId,
        source_id: ObjectId,
        exiled_count: u32,
    },
    /// Sandbox audit log: a player with debug permission submitted a
    /// `GameAction::Debug(_)`. `description` is the engine-authored summary
    /// from `DebugAction::describe`; the FE renders it verbatim.
    DebugActionUsed {
        player_id: PlayerId,
        description: String,
    },
    /// Sandbox audit log: the host granted a player permission to submit
    /// `GameAction::Debug(_)`.
    DebugPermissionGranted {
        host: PlayerId,
        player_id: PlayerId,
    },
    /// Sandbox audit log: the host revoked a player's debug permission.
    DebugPermissionRevoked {
        host: PlayerId,
        player_id: PlayerId,
    },
}

impl GameEvent {
    /// CR 702.122b + CR 702.171c: the object the paying creatures referred to,
    /// independent of whether the ability affected it when it resolved.
    pub(crate) fn crew_or_saddle_source(&self) -> Option<ObjectIncarnationRef> {
        match self {
            Self::VehicleCrewed { source, .. } | Self::Saddled { source, .. } => *source,
            Self::GameStarted
            | Self::LibraryPileDisclosed(_)
            | Self::HiddenSearchViewed { .. }
            | Self::TurnStarted { .. }
            | Self::ExtraTurnCreated { .. }
            | Self::PhaseChanged { .. }
            | Self::PhaseChangedFor { .. }
            | Self::PriorityPassed { .. }
            | Self::SpellCast { .. }
            | Self::Mutated { .. }
            | Self::Augmented { .. }
            | Self::Melded { .. }
            | Self::SpellCopied { .. }
            | Self::XValueChosen { .. }
            | Self::AbilityActivated { .. }
            | Self::ZoneChanged { .. }
            | Self::LifeChanged { .. }
            | Self::ManaAdded { .. }
            | Self::TappedForMana { .. }
            | Self::ManaAbilityProduced { .. }
            | Self::ManaPoolEmptied { .. }
            | Self::ManaBurn { .. }
            | Self::ManaRecolored { .. }
            | Self::PermanentTapped { .. }
            | Self::CreatureExerted { .. }
            | Self::CreatureEnlisted { .. }
            | Self::ArmyAmassed { .. }
            | Self::Explored { .. }
            | Self::Foretold { .. }
            | Self::BecameForetold { .. }
            | Self::PlayerLost { .. }
            | Self::MulliganStarted
            | Self::CardsDrawn { .. }
            | Self::CardDrawn { .. }
            | Self::PermanentUntapped { .. }
            | Self::PermanentPhasedOut { .. }
            | Self::PermanentPhasedIn { .. }
            | Self::PlayerPhasedOut { .. }
            | Self::PlayerPhasedIn { .. }
            | Self::LandPlayed { .. }
            | Self::StackPushed { .. }
            | Self::AbilityTriggered { .. }
            | Self::StackResolved { .. }
            | Self::Discarded { .. }
            | Self::Milled { .. }
            | Self::DamageCleared { .. }
            | Self::GameOver { .. }
            | Self::ResolutionHalted { .. }
            | Self::ShortcutRepetition { .. }
            | Self::DamageDealt { .. }
            | Self::DamagePrevented { .. }
            | Self::SpellCountered { .. }
            | Self::SpellCastCancelled { .. }
            | Self::CounterAdded { .. }
            | Self::SagaChapterAbilityResolved { .. }
            | Self::ObjectIntensified { .. }
            | Self::Evolved { .. }
            | Self::UnTellPerformed { .. }
            | Self::PhraseSaid { .. }
            | Self::GotchaSaid { .. }
            | Self::ObjectTouched { .. }
            | Self::CounterRemoved { .. }
            | Self::TokenCreated { .. }
            | Self::ObjectConjured { .. }
            | Self::CardCopyCreated { .. }
            | Self::CreatureDestroyed { .. }
            | Self::PermanentSacrificed { .. }
            | Self::ControllerChanged { .. }
            | Self::EffectResolved { .. }
            | Self::Attached { .. }
            | Self::Unattached { .. }
            | Self::ContinuousEffectEnded { .. }
            | Self::AttackersDeclared { .. }
            | Self::BlockersDeclared { .. }
            | Self::AttackerBecameBlocked { .. }
            | Self::AttackerBecameBlockedByFilteredBlocker { .. }
            | Self::CombatTaxPaid { .. }
            | Self::CombatTaxDeclined { .. }
            | Self::BecomesTarget { .. }
            | Self::Stationed { .. }
            | Self::ReplacementApplied { .. }
            | Self::Transformed { .. }
            | Self::Flipped { .. }
            | Self::Specialized { .. }
            | Self::DayNightChanged { .. }
            | Self::TurnedFaceUp { .. }
            | Self::TurnedFaceDown { .. }
            | Self::CardsRevealed { .. }
            | Self::ChosenNumbersRevealed { .. }
            | Self::CombatDamageDealtToPlayer { .. }
            | Self::PlayerEliminated { .. }
            | Self::CrimeCommitted { .. }
            | Self::Cycled { .. }
            | Self::PlayerPerformedAction { .. }
            | Self::CardPredicateGuessMade { .. }
            | Self::FaceDilemmaPlaced { .. }
            | Self::CardNamed { .. }
            | Self::Regenerated { .. }
            | Self::CreatureSuspected { .. }
            | Self::CreatureNoLongerSuspected { .. }
            | Self::Detained { .. }
            | Self::BecamePrepared { .. }
            | Self::BecameUnprepared { .. }
            | Self::CaseSolved { .. }
            | Self::ClassLevelGained { .. }
            | Self::MonarchChanged { .. }
            | Self::CityBlessingGained { .. }
            | Self::EnduringStoryGained { .. }
            | Self::DieRolled { .. }
            | Self::DieRollIgnored { .. }
            | Self::StartingPlayerContest { .. }
            | Self::CoinFlipped { .. }
            | Self::RingTemptsYou { .. }
            | Self::RoomEntered { .. }
            | Self::RoomDoorUnlocked { .. }
            | Self::BecomesPlotted { .. }
            | Self::DungeonCompleted { .. }
            | Self::Planeswalked { .. }
            | Self::ChaosEnsued { .. }
            | Self::PlanarDieRolled { .. }
            | Self::SchemeSetInMotion { .. }
            | Self::SchemeAbandoned { .. }
            | Self::InitiativeTaken { .. }
            | Self::AttractionOpened { .. }
            | Self::ContraptionAssembled { .. }
            | Self::StickerPlaced { .. }
            | Self::AttractionsRolledToVisit { .. }
            | Self::AttractionVisited { .. }
            | Self::ContraptionCranked { .. }
            | Self::Firebend { .. }
            | Self::Airbend { .. }
            | Self::Earthbend { .. }
            | Self::Waterbend { .. }
            | Self::CompanionRevealed { .. }
            | Self::CompanionMovedToHand { .. }
            | Self::NinjutsuActivated { .. }
            | Self::KeywordAbilityActivated { .. }
            | Self::CreatureExploited { .. }
            | Self::EnergyChanged { .. }
            | Self::SpeedChanged { .. }
            | Self::PlayerCounterChanged { .. }
            | Self::ManaExpended { .. }
            | Self::PhysicalContestStarted { .. }
            | Self::PhysicalContestResolved { .. }
            | Self::Clash { .. }
            | Self::VoteCast { .. }
            | Self::VoteResolved { .. }
            | Self::PowerToughnessChanged { .. }
            | Self::CascadeMissed { .. }
            | Self::DebugActionUsed { .. }
            | Self::DebugPermissionGranted { .. }
            | Self::DebugPermissionRevoked { .. } => None,
        }
    }

    /// CR 608.2 + CR 608.2n: the objects this event records as the source of a
    /// spell or ability that resolved, or as an object paid for one: the
    /// resolution itself, a Saga chapter ability's Saga (CR 714.2b), the
    /// permanent a crew, saddle or station ability acted for and the creatures
    /// tapped to pay for it (CR 702.122a / CR 702.171a / CR 702.184a), and the
    /// source of a choice, vote or result its resolution recorded. Such an
    /// event can complete a resolution that paused for a choice, in a later
    /// batch, after the ability has left the stack.
    pub(crate) fn for_each_resolution_object_id(&self, visit: &mut impl FnMut(ObjectId)) {
        match self {
            Self::EffectResolved { source_id, .. }
            | Self::VoteCast { source_id, .. }
            | Self::VoteResolved { source_id, .. }
            | Self::ArmyAmassed { source_id, .. }
            | Self::TokenCreated { source_id, .. }
            | Self::CascadeMissed { source_id, .. }
            | Self::Firebend { source_id, .. }
            | Self::Airbend { source_id, .. }
            | Self::Earthbend { source_id, .. }
            | Self::Waterbend { source_id, .. } => visit(*source_id),
            Self::CardNamed { source_id, .. } | Self::CardPredicateGuessMade { source_id, .. } => {
                source_id.iter().copied().for_each(visit);
            }
            Self::SagaChapterAbilityResolved { saga, .. } => {
                visit(saga.identity.reference.object_id);
            }
            Self::VehicleCrewed {
                vehicle_id: permanent,
                source,
                creatures,
            }
            | Self::Saddled {
                mount_id: permanent,
                source,
                creatures,
            } => {
                permanent
                    .iter()
                    .chain(source.iter().map(|pin| &pin.object_id))
                    .chain(creatures.iter())
                    .copied()
                    .for_each(visit);
            }
            Self::Stationed {
                spacecraft_id,
                creature_id,
                counters_added: _,
            } => {
                visit(*spacecraft_id);
                visit(*creature_id);
            }
            Self::GameStarted
            | Self::LibraryPileDisclosed(_)
            | Self::HiddenSearchViewed { .. }
            | Self::TurnStarted { .. }
            | Self::ExtraTurnCreated { .. }
            | Self::PhaseChanged { .. }
            | Self::PhaseChangedFor { .. }
            | Self::PriorityPassed { .. }
            | Self::SpellCast { .. }
            | Self::Mutated { .. }
            | Self::Augmented { .. }
            | Self::Melded { .. }
            | Self::SpellCopied { .. }
            | Self::XValueChosen { .. }
            | Self::AbilityActivated { .. }
            | Self::ZoneChanged { .. }
            | Self::LifeChanged { .. }
            | Self::ManaAdded { .. }
            | Self::TappedForMana { .. }
            | Self::ManaAbilityProduced { .. }
            | Self::ManaPoolEmptied { .. }
            | Self::ManaBurn { .. }
            | Self::ManaRecolored { .. }
            | Self::PermanentTapped { .. }
            | Self::CreatureExerted { .. }
            | Self::CreatureEnlisted { .. }
            | Self::Explored { .. }
            | Self::Foretold { .. }
            | Self::BecameForetold { .. }
            | Self::PlayerLost { .. }
            | Self::MulliganStarted
            | Self::CardsDrawn { .. }
            | Self::CardDrawn { .. }
            | Self::PermanentUntapped { .. }
            | Self::PermanentPhasedOut { .. }
            | Self::PermanentPhasedIn { .. }
            | Self::PlayerPhasedOut { .. }
            | Self::PlayerPhasedIn { .. }
            | Self::LandPlayed { .. }
            | Self::StackPushed { .. }
            | Self::AbilityTriggered { .. }
            | Self::StackResolved { .. }
            | Self::Discarded { .. }
            | Self::Milled { .. }
            | Self::DamageCleared { .. }
            | Self::GameOver { .. }
            | Self::ResolutionHalted { .. }
            | Self::ShortcutRepetition { .. }
            | Self::DamageDealt { .. }
            | Self::DamagePrevented { .. }
            | Self::SpellCountered { .. }
            | Self::SpellCastCancelled { .. }
            | Self::CounterAdded { .. }
            | Self::ObjectIntensified { .. }
            | Self::Evolved { .. }
            | Self::UnTellPerformed { .. }
            | Self::PhraseSaid { .. }
            | Self::GotchaSaid { .. }
            | Self::ObjectTouched { .. }
            | Self::CounterRemoved { .. }
            | Self::ObjectConjured { .. }
            | Self::CardCopyCreated { .. }
            | Self::CreatureDestroyed { .. }
            | Self::PermanentSacrificed { .. }
            | Self::ControllerChanged { .. }
            | Self::Attached { .. }
            | Self::Unattached { .. }
            | Self::ContinuousEffectEnded { .. }
            | Self::AttackersDeclared { .. }
            | Self::BlockersDeclared { .. }
            | Self::AttackerBecameBlocked { .. }
            | Self::AttackerBecameBlockedByFilteredBlocker { .. }
            | Self::CombatTaxPaid { .. }
            | Self::CombatTaxDeclined { .. }
            | Self::BecomesTarget { .. }
            | Self::ReplacementApplied { .. }
            | Self::Transformed { .. }
            | Self::Flipped { .. }
            | Self::Specialized { .. }
            | Self::DayNightChanged { .. }
            | Self::TurnedFaceUp { .. }
            | Self::TurnedFaceDown { .. }
            | Self::CardsRevealed { .. }
            | Self::ChosenNumbersRevealed { .. }
            | Self::CombatDamageDealtToPlayer { .. }
            | Self::PlayerEliminated { .. }
            | Self::CrimeCommitted { .. }
            | Self::Cycled { .. }
            | Self::PlayerPerformedAction { .. }
            | Self::FaceDilemmaPlaced { .. }
            | Self::Regenerated { .. }
            | Self::CreatureSuspected { .. }
            | Self::CreatureNoLongerSuspected { .. }
            | Self::Detained { .. }
            | Self::BecamePrepared { .. }
            | Self::BecameUnprepared { .. }
            | Self::CaseSolved { .. }
            | Self::ClassLevelGained { .. }
            | Self::MonarchChanged { .. }
            | Self::CityBlessingGained { .. }
            | Self::EnduringStoryGained { .. }
            | Self::DieRolled { .. }
            | Self::DieRollIgnored { .. }
            | Self::StartingPlayerContest { .. }
            | Self::CoinFlipped { .. }
            | Self::RingTemptsYou { .. }
            | Self::RoomEntered { .. }
            | Self::RoomDoorUnlocked { .. }
            | Self::BecomesPlotted { .. }
            | Self::DungeonCompleted { .. }
            | Self::Planeswalked { .. }
            | Self::ChaosEnsued { .. }
            | Self::PlanarDieRolled { .. }
            | Self::SchemeSetInMotion { .. }
            | Self::SchemeAbandoned { .. }
            | Self::InitiativeTaken { .. }
            | Self::AttractionOpened { .. }
            | Self::ContraptionAssembled { .. }
            | Self::StickerPlaced { .. }
            | Self::AttractionsRolledToVisit { .. }
            | Self::AttractionVisited { .. }
            | Self::ContraptionCranked { .. }
            | Self::CompanionRevealed { .. }
            | Self::CompanionMovedToHand { .. }
            | Self::NinjutsuActivated { .. }
            | Self::KeywordAbilityActivated { .. }
            | Self::CreatureExploited { .. }
            | Self::EnergyChanged { .. }
            | Self::SpeedChanged { .. }
            | Self::PlayerCounterChanged { .. }
            | Self::ManaExpended { .. }
            | Self::PhysicalContestStarted { .. }
            | Self::PhysicalContestResolved { .. }
            | Self::Clash { .. }
            | Self::PowerToughnessChanged { .. }
            | Self::DebugActionUsed { .. }
            | Self::DebugPermissionGranted { .. }
            | Self::DebugPermissionRevoked { .. } => {}
        }
    }

    /// CR 400.7 + CR 702.26b + CR 702.26d: the original permanent can phase
    /// back in before a payer trigger resolves. A new incarnation never qualifies.
    pub(crate) fn crew_or_saddle_recipient(
        &self,
        state: &super::game_state::GameState,
    ) -> Option<ObjectId> {
        let source = self.crew_or_saddle_source()?;
        crate::game::targeting::phased_in_permanent_for_pin(state, source).map(|object| object.id)
    }

    /// Widen operands before subtraction: every difference of i32 readings is exact.
    pub(crate) fn power_toughness_change(
        object_id: ObjectId,
        incarnation: u64,
        kind: PowerToughnessChangeKind,
        before: (i32, i32),
        after: (i32, i32),
    ) -> Self {
        Self::PowerToughnessChanged {
            object_id,
            incarnation: Some(incarnation),
            kind,
            power: after.0,
            toughness: after.1,
            power_delta: i64::from(after.0) - i64::from(before.0),
            toughness_delta: i64::from(after.1) - i64::from(before.1),
        }
    }

    /// CR 601.2h + CR 601.2i: Capture the completed cast from its stack object.
    pub(crate) fn spell_cast(
        state: &super::game_state::GameState,
        spell: &crate::game::game_object::GameObject,
        controller: PlayerId,
    ) -> Self {
        Self::SpellCast {
            card_id: spell.card_id,
            controller,
            object_id: spell.id,
            cast_mana_value: Some(spell.spell_mana_value()),
            cast_mana_spent: Some(spell.mana_spent_to_cast_amount),
            cast_incarnation: Some(spell.incarnation),
            linked_exile: spell
                .cast_occurrence
                .and_then(|occurrence| {
                    crate::game::ledger::spell_cast_record_at(state, occurrence, spell.id)
                })
                .map_or_else(Vec::new, |record| record.linked_exile.clone()),
        }
    }

    /// CR 701.8a + CR 400.7: a `CreatureDestroyed` event for `object_id`,
    /// published after its destruction's move, stamped with the incarnation
    /// that move took off the battlefield.
    pub(crate) fn creature_destroyed(
        state: &super::game_state::GameState,
        object_id: ObjectId,
        source_id: Option<ObjectId>,
    ) -> Self {
        GameEvent::CreatureDestroyed {
            object_id,
            source_id,
            incarnation: departed_incarnation(state, object_id),
        }
    }

    /// CR 701.21a + CR 400.7: a `PermanentSacrificed` event for `object_id`,
    /// published after its sacrifice's move, stamped with the incarnation that
    /// move took off the battlefield.
    pub(crate) fn permanent_sacrificed(
        state: &super::game_state::GameState,
        object_id: ObjectId,
        player_id: PlayerId,
    ) -> Self {
        GameEvent::PermanentSacrificed {
            object_id,
            player_id,
            incarnation: departed_incarnation(state, object_id),
        }
    }

    /// CR 400.7 + CR 608.2h: a `PermanentTapped` event for `object_id`, stamped
    /// with the incarnation of the permanent that is tapped now, so a later
    /// "that permanent's controller" names this object even if it has left and
    /// returned as a new one.
    pub(crate) fn permanent_tapped(
        state: &super::game_state::GameState,
        object_id: ObjectId,
        caused_by: Option<ObjectId>,
    ) -> Self {
        GameEvent::PermanentTapped {
            object_id,
            caused_by,
            incarnation: state.objects.get(&object_id).map(|obj| obj.incarnation),
        }
    }

    /// Every object id this event names: its own fields, nested cause events, and,
    /// as far as `reach` goes, the runtime records and snapshots it carries. What
    /// identifies an object beyond its id (a zone-change record, whose journal
    /// coordinates locate the ledger entry naming the object, and a card's
    /// `CardId`) goes to `on_subject` before that object's id is visited. The
    /// viewer projection uses it to drop a hidden card's id from a retained
    /// trigger event (CR 400.2).
    pub(crate) fn for_each_object_id_mut(
        &mut self,
        reach: RecordIdReach,
        f: &mut impl FnMut(&mut ObjectId),
        on_subject: &mut impl FnMut(EventSubject<'_>),
    ) {
        match self {
            GameEvent::HiddenSearchViewed {
                searcher: _,
                cards,
                audience: _,
            } => {
                for card in cards {
                    visit_library_search_card_view_object_ids(card, f, on_subject);
                }
            }
            GameEvent::LibraryPileDisclosed(disclosure) => {
                let LibraryPileDisclosure {
                    operation: _,
                    player: _,
                    face_up_names: _,
                    private_cards,
                    audience: _,
                } = &mut **disclosure;
                private_cards.iter_mut().for_each(&mut *f);
            }
            GameEvent::SpellCast {
                card_id,
                controller: _,
                object_id,
                cast_mana_value: _,
                cast_mana_spent: _,
                cast_incarnation: _,
                linked_exile,
            } => {
                on_subject(EventSubject::Card(card_id));
                f(object_id);
                for source in linked_exile {
                    visit_linked_ability_source_object_ids(source, f);
                }
            }
            GameEvent::Mutated {
                merged_id,
                merging_id,
                controller: _,
            } => {
                f(merged_id);
                f(merging_id);
            }
            GameEvent::Augmented {
                merged_id,
                augmenting_id,
                controller: _,
            } => {
                f(merged_id);
                f(augmenting_id);
            }
            GameEvent::Melded {
                object_id,
                partner_id,
                controller: _,
            } => {
                f(object_id);
                f(partner_id);
            }
            // CR 707.10: a copy carries the card id of the card at the root of
            // what it copied.
            GameEvent::SpellCopied {
                card_id,
                controller: _,
                object_id,
                original_id,
            } => {
                on_subject(EventSubject::Card(card_id));
                f(object_id);
                f(original_id);
            }
            GameEvent::XValueChosen {
                player: _,
                object_id,
                value: _,
            } => {
                f(object_id);
            }
            GameEvent::AbilityActivated {
                player_id: _,
                source_id,
                kind: _,
                departed_source_lki,
                trigger_state: _,
                stack_entry,
                // Ability AST, not a runtime object reference.
                activation_cost: _,
                loyalty_counters_removed: _,
            } => {
                f(source_id);
                if let Some(lki) = departed_source_lki {
                    visit_lki_snapshot_object_ids(lki, f);
                }
                stack_entry.iter_mut().for_each(&mut *f);
            }
            GameEvent::ZoneChanged {
                object_id,
                from: _,
                to: _,
                record,
            } => {
                f(object_id);
                on_subject(EventSubject::Record(record));
                reach.visit_record(record, f, on_subject);
            }
            GameEvent::LifeChanged {
                player_id: _,
                amount: _,
                new_total: _,
                damage_source,
            } => {
                let DamageResultSource(source) = damage_source;
                source.iter_mut().for_each(&mut *f);
            }
            GameEvent::ManaAdded {
                player_id: _,
                mana_type: _,
                source_id,
                tap_state: _,
            } => {
                f(source_id);
            }
            GameEvent::TappedForMana {
                player_id: _,
                source_id,
                produced: _,
                tap_state: _,
            } => {
                f(source_id);
            }
            GameEvent::ManaAbilityProduced {
                player_id: _,
                source_id,
                produced: _,
                resolution: _,
                trigger_state: _,
            } => {
                f(source_id);
            }
            GameEvent::ManaPoolEmptied {
                player_id: _,
                source_id,
                color: _,
            } => {
                f(source_id);
            }
            GameEvent::PermanentTapped {
                object_id,
                caused_by,
                incarnation: _,
            } => {
                f(object_id);
                caused_by.iter_mut().for_each(&mut *f);
            }
            GameEvent::CreatureExerted {
                object_id,
                player: _,
                origin: _,
                attack_permission,
            } => {
                f(object_id);
                if let Some(trigger) = attack_permission {
                    visit_trigger_definition_ref_object_ids(trigger, f);
                }
            }
            GameEvent::CreatureEnlisted {
                attacker,
                tapped,
                tapped_snapshot,
            } => {
                f(attacker);
                f(tapped);
                visit_cost_paid_object_snapshot_object_ids(tapped_snapshot, f);
            }
            GameEvent::ArmyAmassed {
                object_id,
                source_id,
                controller: _,
            } => {
                f(object_id);
                f(source_id);
            }
            GameEvent::Foretold {
                player_id: _,
                object_id,
            } => {
                f(object_id);
            }
            GameEvent::BecameForetold { object_id } => {
                f(object_id);
            }
            GameEvent::CardDrawn {
                player_id: _,
                object_id,
                nth_in_turn: _,
                nth_in_step: _,
            } => {
                f(object_id);
            }
            GameEvent::PermanentUntapped { object_id } => {
                f(object_id);
            }
            GameEvent::PermanentPhasedOut {
                object_id,
                indirect: _,
            } => {
                f(object_id);
            }
            GameEvent::PermanentPhasedIn { object_id } => {
                f(object_id);
            }
            GameEvent::LandPlayed {
                object_id,
                player_id: _,
                from_zone: _,
                linked_exile,
            } => {
                f(object_id);
                for source in linked_exile {
                    visit_linked_ability_source_object_ids(source, f);
                }
            }
            GameEvent::StackPushed { object_id } => {
                f(object_id);
            }
            GameEvent::AbilityTriggered {
                stack_entry,
                source_id,
                controller: _,
                origin: _,
                causes,
            } => {
                stack_entry.iter_mut().for_each(&mut *f);
                f(source_id);
                for cause in causes {
                    cause.for_each_object_id_mut(reach, f, on_subject);
                }
            }
            GameEvent::StackResolved {
                object_id,
                outcome: _,
            } => {
                f(object_id);
            }
            GameEvent::Discarded {
                player_id: _,
                object_id,
                source_id,
            } => {
                f(object_id);
                source_id.iter_mut().for_each(&mut *f);
            }
            GameEvent::Milled {
                player_id: _,
                object_id,
                to: _,
            } => {
                f(object_id);
            }
            GameEvent::DamageCleared { object_id } => {
                f(object_id);
            }
            GameEvent::ResolutionHalted { involved } => {
                involved.iter_mut().for_each(&mut *f);
            }
            GameEvent::DamageDealt {
                source_id,
                target,
                amount: _,
                is_combat: _,
                excess: _,
                source_incarnation: _,
                target_incarnation: _,
            } => {
                f(source_id);
                visit_target_ref_object_ids(target, f);
            }
            GameEvent::DamagePrevented {
                source_id,
                target,
                amount: _,
            } => {
                f(source_id);
                visit_target_ref_object_ids(target, f);
            }
            GameEvent::SpellCountered {
                object_id,
                countered_by,
                countered_by_controller: _,
            } => {
                f(object_id);
                f(countered_by);
            }
            GameEvent::CounterAdded {
                object_id,
                counter_type: _,
                count: _,
                actor: _,
                instruction_lead: _,
            } => {
                f(object_id);
            }
            GameEvent::SagaChapterAbilityResolved {
                saga,
                controller: _,
                chapter: _,
                final_chapter: _,
            } => {
                reach.visit_source_context(saga, f, on_subject);
            }
            GameEvent::ObjectIntensified {
                object_id,
                amount: _,
            } => {
                f(object_id);
            }
            GameEvent::Evolved { object_id } => {
                f(object_id);
            }
            GameEvent::GotchaSaid {
                player: _,
                source,
                returns,
            } => {
                visit_object_identity_binding_object_ids(source, f);
                visit_object_identity_binding_object_ids(returns, f);
            }
            GameEvent::ObjectTouched {
                player: _,
                object_id,
            } => {
                f(object_id);
            }
            GameEvent::CounterRemoved {
                object_id,
                counter_type: _,
                count: _,
                instruction_lead: _,
            } => {
                f(object_id);
            }
            // `name` is elided, not bound: a pattern naming every field reads as a construction
            // to the battlefield-entry census, which pins the token emitter as the only one.
            GameEvent::TokenCreated {
                object_id,
                source_id,
                ..
            } => {
                f(object_id);
                f(source_id);
            }
            GameEvent::ObjectConjured { object_id, name: _ } => {
                f(object_id);
            }
            GameEvent::CardCopyCreated { object_id, name: _ } => {
                f(object_id);
            }
            GameEvent::CreatureDestroyed {
                object_id,
                source_id,
                incarnation: _,
            } => {
                f(object_id);
                source_id.iter_mut().for_each(&mut *f);
            }
            GameEvent::PermanentSacrificed {
                object_id,
                player_id: _,
                incarnation: _,
            } => {
                f(object_id);
            }
            GameEvent::ControllerChanged {
                object_id,
                old_controller: _,
                new_controller: _,
                evidence: _,
            } => {
                f(object_id);
            }
            GameEvent::EffectResolved {
                kind: _,
                source_id,
                subject,
            } => {
                f(source_id);
                if let Some(snapshot) = subject {
                    visit_event_object_snapshot_object_ids(snapshot, f);
                }
            }
            GameEvent::Explored {
                explorer,
                revealed: _,
            } => {
                if let Some(snapshot) = explorer {
                    visit_event_object_snapshot_object_ids(snapshot, f);
                }
            }
            GameEvent::SpellCastCancelled {
                player_id: _,
                object_id,
                returned_to: _,
            } => {
                f(object_id);
            }
            GameEvent::Attached {
                attachment_id,
                target,
            } => {
                f(attachment_id);
                visit_target_ref_object_ids(target, f);
            }
            GameEvent::Unattached {
                attachment_id,
                old_target,
            } => {
                f(attachment_id);
                visit_target_ref_object_ids(old_target, f);
            }
            GameEvent::ContinuousEffectEnded {
                group: _,
                source_id,
                player: _,
            } => {
                f(source_id);
            }
            GameEvent::AttackersDeclared {
                attacker_ids,
                defending_player: _,
                attacks,
                declaration_records,
            } => {
                attacker_ids.iter_mut().for_each(&mut *f);
                for (attacker, target) in attacks {
                    f(attacker);
                    visit_attack_target_object_ids(target, f);
                }
                for record in declaration_records {
                    visit_attack_declaration_record_object_ids(record, f);
                }
            }
            GameEvent::BlockersDeclared {
                assignments,
                blocker_incarnations: _,
            } => {
                for (attacker, blocker) in assignments {
                    f(attacker);
                    f(blocker);
                }
            }
            GameEvent::AttackerBecameBlocked {
                attacker,
                attacker_incarnation: _,
            } => {
                f(attacker);
            }
            GameEvent::AttackerBecameBlockedByFilteredBlocker { attacker, blocker } => {
                f(attacker);
                f(blocker);
            }
            GameEvent::CombatTaxDeclined { player: _, dropped } => {
                dropped.iter_mut().for_each(&mut *f);
            }
            GameEvent::BecomesTarget {
                target,
                source_id,
                source_controller: _,
                targeter: _,
            } => {
                visit_target_ref_object_ids(target, f);
                f(source_id);
            }
            GameEvent::VehicleCrewed {
                vehicle_id,
                source,
                creatures,
            } => {
                vehicle_id.iter_mut().for_each(&mut *f);
                if let Some(source) = source {
                    f(&mut source.object_id);
                }
                creatures.iter_mut().for_each(&mut *f);
            }
            GameEvent::Stationed {
                spacecraft_id,
                creature_id,
                counters_added: _,
            } => {
                f(spacecraft_id);
                f(creature_id);
            }
            GameEvent::Saddled {
                mount_id,
                source,
                creatures,
            } => {
                mount_id.iter_mut().for_each(&mut *f);
                if let Some(source) = source {
                    f(&mut source.object_id);
                }
                creatures.iter_mut().for_each(&mut *f);
            }
            GameEvent::ReplacementApplied {
                source_id,
                event_type: _,
            } => {
                f(source_id);
            }
            GameEvent::Transformed { object_id } => {
                f(object_id);
            }
            GameEvent::Flipped { object_id } => {
                f(object_id);
            }
            GameEvent::Specialized {
                object_id,
                color: _,
            } => {
                f(object_id);
            }
            GameEvent::TurnedFaceUp {
                object_id,
                incarnation: _,
                zone: _,
            } => {
                f(object_id);
            }
            GameEvent::TurnedFaceDown { object_id } => {
                f(object_id);
            }
            GameEvent::CardsRevealed {
                player: _,
                card_ids,
                card_names: _,
                occurrences,
            } => {
                card_ids.iter_mut().for_each(&mut *f);
                for occurrence in occurrences {
                    f(&mut occurrence.object_id);
                }
            }
            GameEvent::CombatDamageDealtToPlayer {
                player_id: _,
                source_amounts,
                total_damage: _,
                source_incarnations,
            } => {
                for (source, _) in source_amounts {
                    f(source);
                }
                for occurrence in source_incarnations {
                    f(&mut occurrence.object_id);
                }
            }
            GameEvent::Cycled {
                player_id: _,
                object_id,
            } => {
                f(object_id);
            }
            GameEvent::CardPredicateGuessMade {
                player_id: _,
                source_id,
                choice: _,
            } => {
                source_id.iter_mut().for_each(&mut *f);
            }
            GameEvent::CardNamed {
                player_id: _,
                source_id,
                name: _,
            } => {
                source_id.iter_mut().for_each(&mut *f);
            }
            GameEvent::Regenerated { object_id } => {
                f(object_id);
            }
            GameEvent::CreatureSuspected { object_id } => {
                f(object_id);
            }
            GameEvent::CreatureNoLongerSuspected { object_id } => {
                f(object_id);
            }
            GameEvent::Detained { object_id } => {
                f(object_id);
            }
            GameEvent::BecamePrepared { object_id } => {
                f(object_id);
            }
            GameEvent::BecameUnprepared { object_id } => {
                f(object_id);
            }
            GameEvent::CaseSolved { object_id } => {
                f(object_id);
            }
            GameEvent::ClassLevelGained {
                object_id,
                level: _,
            } => {
                f(object_id);
            }
            GameEvent::DieRolled {
                player_id: _,
                sides: _,
                result: _,
                pre_entry_source,
            } => {
                pre_entry_source.iter_mut().for_each(&mut *f);
            }
            GameEvent::RingTemptsYou {
                player_id: _,
                chosen_bearer,
            } => {
                chosen_bearer.iter_mut().for_each(&mut *f);
            }
            GameEvent::RoomDoorUnlocked {
                player_id: _,
                object_id,
                door: _,
                fully_unlocked: _,
            } => {
                f(object_id);
            }
            GameEvent::BecomesPlotted {
                object_id,
                player_id: _,
            } => {
                f(object_id);
            }
            GameEvent::Planeswalked {
                player_id: _,
                from,
                to,
            } => {
                from.iter_mut().for_each(&mut *f);
                to.iter_mut().for_each(&mut *f);
            }
            GameEvent::ChaosEnsued { plane_id } => {
                f(plane_id);
            }
            GameEvent::SchemeSetInMotion {
                player_id: _,
                scheme_id,
            } => {
                f(scheme_id);
            }
            GameEvent::SchemeAbandoned {
                player_id: _,
                scheme_id,
            } => {
                f(scheme_id);
            }
            GameEvent::AttractionOpened {
                player_id: _,
                object_id,
            } => {
                f(object_id);
            }
            GameEvent::ContraptionAssembled {
                player_id: _,
                object_id,
                sprocket: _,
            } => {
                f(object_id);
            }
            GameEvent::StickerPlaced {
                player_id: _,
                object_id,
                kind: _,
            } => {
                f(object_id);
            }
            GameEvent::AttractionVisited {
                player_id: _,
                roll: _,
                attraction_id,
            } => {
                f(attraction_id);
            }
            GameEvent::ContraptionCranked {
                player_id: _,
                sprocket: _,
                contraption_id,
            } => {
                f(contraption_id);
            }
            GameEvent::Firebend {
                source_id,
                controller: _,
            } => {
                f(source_id);
            }
            GameEvent::Airbend {
                source_id,
                controller: _,
            } => {
                f(source_id);
            }
            GameEvent::Earthbend {
                source_id,
                controller: _,
            } => {
                f(source_id);
            }
            GameEvent::Waterbend {
                source_id,
                controller: _,
            } => {
                f(source_id);
            }
            GameEvent::NinjutsuActivated {
                player_id: _,
                source_id,
            } => {
                f(source_id);
            }
            GameEvent::KeywordAbilityActivated {
                ability_tag: _,
                player_id: _,
                source_id,
                is_mana_ability: _,
            } => {
                f(source_id);
            }
            GameEvent::CreatureExploited {
                exploiter,
                exploiter_incarnation: _,
                sacrificed,
                record,
            } => {
                f(exploiter);
                f(sacrificed);
                on_subject(EventSubject::Record(record));
                reach.visit_record(record, f, on_subject);
            }
            GameEvent::VoteCast {
                voter: _,
                choice: _,
                source_id,
            } => {
                f(source_id);
            }
            GameEvent::VoteResolved {
                source_id,
                tallies: _,
            } => {
                f(source_id);
            }
            GameEvent::PowerToughnessChanged {
                object_id,
                incarnation: _,
                kind: _,
                power: _,
                toughness: _,
                power_delta: _,
                toughness_delta: _,
            } => {
                f(object_id);
            }
            GameEvent::CascadeMissed {
                controller: _,
                source_id,
                exiled_count: _,
            } => {
                f(source_id);
            }
            GameEvent::GameStarted
            | GameEvent::TurnStarted {
                player_id: _,
                turn_number: _,
            }
            | GameEvent::ExtraTurnCreated {
                player_id: _,
                anchor: _,
            }
            | GameEvent::PhaseChanged { phase: _ }
            | GameEvent::PhaseChangedFor {
                phase: _,
                player: _,
            }
            | GameEvent::PriorityPassed { player_id: _ }
            | GameEvent::ManaBurn {
                player_id: _,
                amount: _,
            }
            | GameEvent::ManaRecolored {
                player_id: _,
                from: _,
                to: _,
            }
            | GameEvent::PlayerLost {
                player_id: _,
                reasons: _,
            }
            | GameEvent::MulliganStarted
            | GameEvent::CardsDrawn {
                player_id: _,
                count: _,
                hand_slot: _,
            }
            | GameEvent::PlayerPhasedOut { player_id: _ }
            | GameEvent::PlayerPhasedIn { player_id: _ }
            | GameEvent::GameOver { winner: _ }
            | GameEvent::ShortcutRepetition {
                controller: _,
                repetition: _,
            }
            | GameEvent::UnTellPerformed { player: _, tell: _ }
            | GameEvent::PhraseSaid {
                player: _,
                phrase: _,
            }
            | GameEvent::CombatTaxPaid {
                player: _,
                total_mana_value: _,
            }
            | GameEvent::DayNightChanged {
                new_state: _,
                previous: _,
            }
            | GameEvent::ChosenNumbersRevealed { numbers: _ }
            | GameEvent::PlayerEliminated { player_id: _ }
            | GameEvent::CrimeCommitted { player_id: _ }
            | GameEvent::PlayerPerformedAction {
                player_id: _,
                action: _,
                look_count: _,
                scry_bottom_count: _,
                scry_top_count: _,
            }
            | GameEvent::FaceDilemmaPlaced { player_id: _ }
            | GameEvent::MonarchChanged { player_id: _ }
            | GameEvent::CityBlessingGained { player_id: _ }
            | GameEvent::EnduringStoryGained { player_id: _ }
            | GameEvent::DieRollIgnored {
                player_id: _,
                sides: _,
                result: _,
            }
            | GameEvent::StartingPlayerContest {
                rounds: _,
                winner: _,
            }
            | GameEvent::CoinFlipped {
                player_id: _,
                won: _,
            }
            | GameEvent::RoomEntered {
                player_id: _,
                dungeon: _,
                room_index: _,
                room_name: _,
            }
            | GameEvent::DungeonCompleted {
                player_id: _,
                dungeon: _,
            }
            | GameEvent::PlanarDieRolled {
                player_id: _,
                face: _,
            }
            | GameEvent::InitiativeTaken { player_id: _ }
            | GameEvent::AttractionsRolledToVisit {
                player_id: _,
                rolls: _,
            }
            | GameEvent::CompanionRevealed {
                player: _,
                card_name: _,
            }
            | GameEvent::CompanionMovedToHand {
                player: _,
                card_name: _,
            }
            | GameEvent::EnergyChanged {
                player: _,
                delta: _,
            }
            | GameEvent::SpeedChanged {
                player: _,
                old_speed: _,
                new_speed: _,
            }
            | GameEvent::PlayerCounterChanged {
                player: _,
                counter_kind: _,
                delta: _,
            }
            | GameEvent::ManaExpended {
                player_id: _,
                amount_spent: _,
                new_cumulative: _,
            }
            | GameEvent::PhysicalContestStarted {
                kind: _,
                participants: _,
            }
            | GameEvent::PhysicalContestResolved {
                kind: _,
                participants: _,
                result: _,
            }
            | GameEvent::Clash {
                controller: _,
                opponent: _,
                controller_mana_value: _,
                opponent_mana_value: _,
                result: _,
            }
            | GameEvent::DebugActionUsed {
                player_id: _,
                description: _,
            }
            | GameEvent::DebugPermissionGranted {
                host: _,
                player_id: _,
            }
            | GameEvent::DebugPermissionRevoked {
                host: _,
                player_id: _,
            } => {}
        }
    }
}

fn visit_object_identity_binding_object_ids(
    binding: &mut ObjectIdentityBinding,
    f: &mut impl FnMut(&mut ObjectId),
) {
    let ObjectIdentityBinding {
        reference,
        expected_zone: _,
    } = binding;
    f(&mut reference.object_id);
}

fn visit_library_search_card_view_object_ids(
    card: &mut LibrarySearchCardView,
    f: &mut impl FnMut(&mut ObjectId),
    on_subject: &mut impl FnMut(EventSubject<'_>),
) {
    let LibrarySearchCardView {
        owner: _,
        zone: _,
        identity,
        card_id,
        printing: _,
        current_face: _,
        front_face: _,
        back_face: _,
    } = card;
    on_subject(EventSubject::Card(card_id));
    f(&mut identity.object_id);
}

fn visit_linked_ability_source_object_ids(
    source: &mut LinkedAbilitySource,
    f: &mut impl FnMut(&mut ObjectId),
) {
    let LinkedAbilitySource {
        creator,
        characteristic_set: _,
    } = source;
    f(&mut creator.object_id);
}

fn visit_target_ref_object_ids(target: &mut TargetRef, f: &mut impl FnMut(&mut ObjectId)) {
    match target {
        TargetRef::Object(id) => f(id),
        TargetRef::Player(_) => {}
    }
}

fn visit_attack_target_object_ids(target: &mut AttackTarget, f: &mut impl FnMut(&mut ObjectId)) {
    match target {
        AttackTarget::Planeswalker(id) | AttackTarget::Battle(id) => f(id),
        AttackTarget::Player(_) => {}
    }
}

fn visit_attach_target_object_ids(target: &mut AttachTarget, f: &mut impl FnMut(&mut ObjectId)) {
    match target {
        AttachTarget::Object(id) => f(id),
        AttachTarget::Player(_) => {}
    }
}

/// How far [`GameEvent::for_each_object_id_mut`] reaches into the zone-change
/// records and latched source contexts an event carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RecordIdReach {
    /// Every id a record or context names.
    Whole,
    /// Every id but a payment snapshot's mana source and a linked-exile
    /// member, which keep the redaction their own carrier policy gives them.
    ExceptPaymentAndLinkedExile,
}

/// What an event latched that identifies one object beyond its id, handed to
/// [`GameEvent::for_each_object_id_mut`]'s `on_subject` before that id is
/// visited.
pub(crate) enum EventSubject<'a> {
    /// A zone-change record: its journal coordinates locate the ledger entry
    /// that names its object.
    Record(&'a mut ZoneChangeRecord),
    /// A card's `CardId`, which names the card as its object id does: a card's
    /// two ids are numbered together as it is loaded, and a copy carries the
    /// card id of the card at the root of what it copied.
    Card(&'a mut CardId),
}

impl RecordIdReach {
    fn visit_record(
        self,
        record: &mut ZoneChangeRecord,
        f: &mut impl FnMut(&mut ObjectId),
        on_subject: &mut impl FnMut(EventSubject<'_>),
    ) {
        visit_zone_change_record_object_ids(record, self, f, on_subject);
    }

    fn visit_source_context(
        self,
        context: &mut TriggerSourceContext,
        f: &mut impl FnMut(&mut ObjectId),
        on_subject: &mut impl FnMut(EventSubject<'_>),
    ) {
        visit_trigger_source_context_object_ids(context, self, f, on_subject);
    }

    fn visit_payment_and_linked_exile(self, visit: impl FnOnce()) {
        match self {
            RecordIdReach::Whole => visit(),
            RecordIdReach::ExceptPaymentAndLinkedExile => {}
        }
    }
}

pub(crate) fn visit_trigger_definition_ref_object_ids(
    trigger: &mut TriggerDefinitionRef,
    f: &mut impl FnMut(&mut ObjectId),
) {
    let TriggerDefinitionRef { source, occurrence } = trigger;
    f(&mut source.object_id);
    visit_trigger_definition_occurrence_ref_object_ids(occurrence, f);
}

/// Every object id an occurrence names: an expanded grant's provider, at each
/// level. Its read-only counterpart is
/// `TriggerDefinitionOccurrenceRef::for_each_incarnation`.
pub(crate) fn visit_trigger_definition_occurrence_ref_object_ids(
    occurrence: &mut TriggerDefinitionOccurrenceRef,
    f: &mut impl FnMut(&mut ObjectId),
) {
    match occurrence {
        TriggerDefinitionOccurrenceRef::ExpandedGrant {
            grant_instance: _,
            provider,
            provider_output_index: _,
        } => visit_trigger_definition_ref_object_ids(provider, f),
        TriggerDefinitionOccurrenceRef::Printed {
            base_set: _,
            printed_index: _,
        }
        | TriggerDefinitionOccurrenceRef::CopiedValue {
            copy_effect: _,
            copied_slot: _,
            printed_origin: _,
        }
        | TriggerDefinitionOccurrenceRef::KeywordCompanion {
            grant_instance: _,
            companion_index: _,
        }
        | TriggerDefinitionOccurrenceRef::CopyRetained {
            grant_instance: _,
            source_base_set: _,
            source_printed_index: _,
        }
        | TriggerDefinitionOccurrenceRef::Granted { grant_instance: _ }
        | TriggerDefinitionOccurrenceRef::Unmaterialized => {}
    }
}

fn visit_trigger_entry_object_ids(entry: &mut TriggerEntry, f: &mut impl FnMut(&mut ObjectId)) {
    let TriggerEntry {
        occurrence,
        // Ability AST, not a runtime object reference.
        definition: _,
    } = entry;
    visit_trigger_definition_occurrence_ref_object_ids(occurrence, f);
}

fn visit_chosen_attribute_object_ids(
    attribute: &mut ChosenAttribute,
    f: &mut impl FnMut(&mut ObjectId),
) {
    match attribute {
        ChosenAttribute::Card(card) => f(&mut card.object_id),
        // Copiable values AST, not a runtime object reference.
        ChosenAttribute::CopiableSnapshot(_) => {}
        ChosenAttribute::Color(_)
        | ChosenAttribute::CreatureType(_)
        | ChosenAttribute::BasicLandType(_)
        | ChosenAttribute::CardType(_)
        | ChosenAttribute::OddOrEven(_)
        | ChosenAttribute::CardName(_)
        | ChosenAttribute::Number(_)
        | ChosenAttribute::RevealedNumber(_)
        | ChosenAttribute::Player(_)
        | ChosenAttribute::TwoColors(_)
        | ChosenAttribute::TributeOutcome(_)
        | ChosenAttribute::Keyword(_)
        | ChosenAttribute::Label(_)
        | ChosenAttribute::Counter(_)
        | ChosenAttribute::Direction(_)
        | ChosenAttribute::NotedManaSpent(_) => {}
    }
}

fn visit_attachment_snapshot_object_ids(
    attachment: &mut AttachmentSnapshot,
    f: &mut impl FnMut(&mut ObjectId),
) {
    let AttachmentSnapshot {
        object_id,
        identity,
        controller: _,
        kind: _,
    } = attachment;
    f(object_id);
    if let Some(identity) = identity {
        f(&mut identity.object_id);
    }
}

fn visit_lki_snapshot_object_ids(lki: &mut LKISnapshot, f: &mut impl FnMut(&mut ObjectId)) {
    let LKISnapshot {
        name: _,
        token_image_ref: _,
        power: _,
        toughness: _,
        base_power: _,
        base_toughness: _,
        mana_value: _,
        controller: _,
        owner: _,
        card_types: _,
        subtypes: _,
        supertypes: _,
        keywords: _,
        colors: _,
        chosen_attributes,
        counters: _,
        tapped: _,
        is_suspected: _,
        was_prepared: _,
        ring_bearer_of: _,
        attachments,
        produceable_mana_types: _,
        intensity: _,
    } = lki;
    for attribute in chosen_attributes {
        visit_chosen_attribute_object_ids(attribute, f);
    }
    for attachment in attachments {
        visit_attachment_snapshot_object_ids(attachment, f);
    }
}

/// Every object id a cost-paid snapshot names: its own, and each one its last
/// known information latched (a chosen card, an attachment).
pub(crate) fn visit_cost_paid_object_snapshot_object_ids(
    snapshot: &mut CostPaidObjectSnapshot,
    f: &mut impl FnMut(&mut ObjectId),
) {
    let CostPaidObjectSnapshot {
        object_id,
        lki,
        incarnation: _,
        resolution_read_zone: _,
        cost_origin: _,
    } = snapshot;
    f(object_id);
    visit_lki_snapshot_object_ids(lki, f);
}

fn visit_attack_declaration_record_object_ids(
    record: &mut AttackDeclarationRecord,
    f: &mut impl FnMut(&mut ObjectId),
) {
    let AttackDeclarationRecord {
        object_id,
        incarnation: _,
        ordinal_this_turn: _,
        lki,
        is_token: _,
        is_commander: _,
    } = record;
    f(object_id);
    visit_lki_snapshot_object_ids(lki, f);
}

fn visit_event_object_snapshot_object_ids(
    snapshot: &mut EventObjectSnapshot,
    f: &mut impl FnMut(&mut ObjectId),
) {
    let EventObjectSnapshot {
        identity,
        controller: _,
        owner: _,
        zone: _,
        name: _,
        core_types: _,
        subtypes: _,
        supertypes: _,
        colors: _,
        keywords: _,
        power: _,
        toughness: _,
        base_power: _,
        base_toughness: _,
        mana_value: _,
        counters: _,
        is_token: _,
        is_commander: _,
        tapped: _,
        face_down: _,
        transformed: _,
        is_suspected: _,
        is_renowned: _,
        is_saddled: _,
        has_no_abilities: _,
        attachments,
        protector: _,
        combat:
            EventCombatSnapshot {
                attacking: _,
                blocking: _,
                blocked: _,
                attacking_alone: _,
                blocking_alone: _,
                defending_player: _,
                related_objects,
            },
        history: _,
        relations:
            EventObjectRelationSnapshot {
                saddled_sources,
                convoked_sources,
                tracked_sets: _,
            },
    } = snapshot;
    f(&mut identity.object_id);
    for attachment in attachments {
        let EventAttachmentSnapshot {
            identity,
            controller: _,
            kind: _,
        } = attachment;
        f(&mut identity.object_id);
    }
    for related in related_objects
        .iter_mut()
        .chain(saddled_sources)
        .chain(convoked_sources)
    {
        f(&mut related.object_id);
    }
}

fn visit_zone_change_combat_status_object_ids(
    status: &mut ZoneChangeCombatStatus,
    f: &mut impl FnMut(&mut ObjectId),
) {
    let ZoneChangeCombatStatus {
        attacking: _,
        blocking: _,
        blocked: _,
        attacking_alone: _,
        blocking_alone: _,
        defending_player: _,
        attack_target,
        attack_target_identity,
    } = status;
    if let Some(target) = attack_target {
        visit_attack_target_object_ids(target, f);
    }
    if let Some(identity) = attack_target_identity {
        f(&mut identity.object_id);
    }
}

fn visit_linked_exile_snapshot_object_ids(
    snapshot: &mut LinkedExileSnapshot,
    f: &mut impl FnMut(&mut ObjectId),
) {
    let LinkedExileSnapshot {
        exiled_id,
        owner: _,
        mana_value: _,
        incarnation: _,
        supplier,
    } = snapshot;
    f(exiled_id);
    match supplier {
        Some(ExileSupplier::Paired(PairedExileSupplier { pair, slot: _ })) => {
            visit_linked_ability_source_object_ids(pair, f);
        }
        Some(ExileSupplier::Granted) | None => {}
    }
}

fn visit_zone_change_record_object_ids(
    record: &mut ZoneChangeRecord,
    reach: RecordIdReach,
    f: &mut impl FnMut(&mut ObjectId),
    on_subject: &mut impl FnMut(EventSubject<'_>),
) {
    let ZoneChangeRecord {
        object_id,
        name: _,
        core_types: _,
        subtypes: _,
        supertypes: _,
        keywords: _,
        trigger_definitions,
        trigger_source_context,
        // Copiable values AST: the projection clears it for a hidden card
        // (`redact_zone_change_record`).
        departure_copy: _,
        power: _,
        toughness: _,
        base_power: _,
        base_toughness: _,
        colors: _,
        mana_value: _,
        controller: _,
        owner: _,
        library_pile_seat: _,
        pile_hand_controller: _,
        arrival: _,
        from_zone: _,
        cast_from_zone: _,
        played_from_zone: _,
        to_zone: _,
        attachments,
        linked_exile_snapshot,
        is_token: _,
        combat_status,
        block_pairs,
        co_departed,
        co_entered,
        instruction_lead: _,
        entered_incarnation: _,
        attached_to,
        turn_zone_change_index: _,
        recorded_turn_number: _,
        is_suspected: _,
        was_prepared: _,
        departed_face_down: _,
        departure: _,
    } = record;
    f(object_id);
    for entry in trigger_definitions {
        visit_trigger_entry_object_ids(entry, f);
    }
    if let Some(context) = trigger_source_context {
        visit_trigger_source_context_object_ids(context, reach, f, on_subject);
    }
    for attachment in attachments {
        visit_attachment_snapshot_object_ids(attachment, f);
    }
    reach.visit_payment_and_linked_exile(|| {
        for snapshot in linked_exile_snapshot {
            visit_linked_exile_snapshot_object_ids(snapshot, f);
        }
    });
    visit_zone_change_combat_status_object_ids(combat_status, f);
    for BlockHistoryPair { blocker, attacker } in block_pairs {
        f(&mut blocker.object_id);
        f(&mut attacker.object_id);
    }
    co_departed.iter_mut().for_each(&mut *f);
    co_entered.iter_mut().for_each(&mut *f);
    if let Some(target) = attached_to {
        visit_attach_target_object_ids(target, f);
    }
}

fn visit_trigger_source_context_object_ids(
    context: &mut TriggerSourceContext,
    reach: RecordIdReach,
    f: &mut impl FnMut(&mut ObjectId),
    on_subject: &mut impl FnMut(EventSubject<'_>),
) {
    let TriggerSourceContext {
        identity,
        lki,
        card_id,
        printed_ref: _,
        printing: _,
        is_token: _,
        created_outside_game: _,
        face_down: _,
        mana_cost: _,
        transformed: _,
        transformed_permanent: _,
        is_renowned: _,
        is_saddled: _,
        echo_due: _,
        harnessed: _,
        saddled_by,
        convoked_creatures,
        // Its solve condition is ability AST, not a runtime object reference.
        case_state: _,
        class_level: _,
        trigger_entries,
        timestamp: _,
        entered_battlefield_turn: _,
        paired_with,
        pair_controller: _,
        attached_to,
        attachments,
        linked_exile_snapshot,
        cards_exiled_this_turn,
        combat_status,
        cast_from_zone: _,
        played_from_zone: _,
        entered_via_ability_source,
        cast_controller: _,
        phase_status: _,
        cast_variant_paid: _,
        gift_recipient: _,
        cast_timing_permission: _,
        cost_x_paid: _,
        cast_spell_keywords: _,
        mana_spent_to_cast: _,
        colors_spent_to_cast: _,
        mana_spent_to_cast_amount: _,
        mana_spent_source_snapshots,
        kickers_paid: _,
        additional_cost_payment_count: _,
        additional_cost_payments,
        cast_cost_paid_object,
        granting_object,
        subject_scope: _,
    } = context;
    on_subject(EventSubject::Card(card_id));
    visit_object_identity_binding_object_ids(identity, f);
    visit_lki_snapshot_object_ids(lki, f);
    saddled_by.iter_mut().for_each(&mut *f);
    convoked_creatures.iter_mut().for_each(&mut *f);
    for entry in trigger_entries {
        visit_trigger_entry_object_ids(entry, f);
    }
    paired_with.iter_mut().for_each(&mut *f);
    if let Some(target) = attached_to {
        visit_attach_target_object_ids(target, f);
    }
    for attachment in attachments {
        visit_attachment_snapshot_object_ids(attachment, f);
    }
    reach.visit_payment_and_linked_exile(|| {
        for snapshot in linked_exile_snapshot {
            visit_linked_exile_snapshot_object_ids(snapshot, f);
        }
    });
    cards_exiled_this_turn.iter_mut().for_each(&mut *f);
    visit_zone_change_combat_status_object_ids(combat_status, f);
    entered_via_ability_source.iter_mut().for_each(&mut *f);
    reach.visit_payment_and_linked_exile(|| {
        for ManaSpentSourceSnapshot { source_id, lki } in mana_spent_source_snapshots {
            f(source_id);
            visit_lki_snapshot_object_ids(lki, f);
        }
    });
    for AdditionalCostInstancePayment {
        origin: _,
        origin_ordinal: _,
        count: _,
        objects_paid: _,
        grant_source,
    } in additional_cost_payments
    {
        grant_source.iter_mut().for_each(&mut *f);
    }
    if let Some(snapshot) = cast_cost_paid_object {
        visit_cost_paid_object_snapshot_object_ids(snapshot, f);
    }
    if let Some(granting_object) = granting_object {
        f(&mut granting_object.object_id);
    }
}

/// CR 400.7 + CR 603.10a: the incarnation `object_id` had when it last left the
/// battlefield, read just after a destroy or sacrifice move. At that point the
/// move's departure row is the object's terminal row; when the move did not
/// happen (it was prevented), there is no terminal battlefield departure, so
/// this is `None`.
fn departed_incarnation(state: &super::game_state::GameState, object_id: ObjectId) -> Option<u64> {
    super::game_state::terminal_battlefield_departure_row(state, object_id)
        .and_then(|row| row.trigger_source_context.as_ref())
        .map(|context| context.identity.reference.incarnation)
}

/// CR 603.2 + CR 702.59a: True when an off-zone trigger source was already
/// functioning in `zone` when `event` occurred — i.e. it did not co-depart into
/// that zone as the triggering object moved there. Shared by off-zone trigger
/// collection and SelfRef co-departure mis-latch gating (CR 400.7e).
pub(crate) fn source_was_not_co_departed_into_zone(
    event: &GameEvent,
    source_id: ObjectId,
    zone: Zone,
) -> bool {
    match event {
        GameEvent::ZoneChanged {
            object_id,
            to,
            record,
            ..
        } if *to == zone => {
            (*object_id != source_id || record.from_zone != Some(Zone::Battlefield))
                && !record.co_departed.contains(&source_id)
        }
        _ => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// CR 601.2i + CR 607.2a: Reconstruct the cast event from its exact
    /// completed occurrence after the card's exile link has been removed.
    #[test]
    fn spell_cast_rebuilds_linked_supplier_from_its_ledger_occurrence() {
        use crate::game::game_object::{GameObject, LinkedAbilitySource};
        use crate::game::ledger::record_spell_cast;
        use crate::game::restrictions::spell_cast_record_for;
        use crate::types::ability::CharacteristicSetRef;
        use crate::types::game_state::{CastingVariant, GameState};
        use crate::types::identifiers::ObjectIncarnationRef;

        let player = PlayerId(0);
        let mut state = GameState::new_two_player(7);
        let mut spell = GameObject::new(
            ObjectId(71),
            CardId(71),
            player,
            "Linked cast".into(),
            Zone::Stack,
        );
        let pair = LinkedAbilitySource {
            creator: ObjectIncarnationRef::of(ObjectId(70), 3),
            characteristic_set: CharacteristicSetRef::Own,
        };
        let mut record = spell_cast_record_for(&spell, Zone::Exile, CastingVariant::Normal, false);
        record.linked_exile = vec![pair];
        spell.cast_occurrence =
            Some(record_spell_cast(&mut state, player, record).expect("record linked cast"));
        let later = spell_cast_record_for(&spell, Zone::Hand, CastingVariant::Normal, false);
        record_spell_cast(&mut state, player, later).expect("record a later unlinked cast");

        assert!(state.exile_links.is_empty());
        assert!(matches!(
            GameEvent::spell_cast(&state, &spell, player),
            GameEvent::SpellCast { linked_exile, .. } if linked_exile == [pair]
        ));
    }

    #[test]
    fn game_started_serializes_as_tagged_union() {
        let event = GameEvent::GameStarted;
        let json = serde_json::to_value(&event).unwrap();
        assert_eq!(json["type"], "GameStarted");
    }

    #[test]
    fn turn_started_serializes_with_data() {
        let event = GameEvent::TurnStarted {
            player_id: PlayerId(0),
            turn_number: 1,
        };
        let json = serde_json::to_value(&event).unwrap();
        assert_eq!(json["type"], "TurnStarted");
        assert_eq!(json["data"]["turn_number"], 1);
    }

    #[test]
    fn stack_resolution_outcome_codec() {
        for outcome in [
            StackResolutionOutcome::Resolved,
            StackResolutionOutcome::AllTargetsIllegal,
            StackResolutionOutcome::InterveningIfFalse,
            StackResolutionOutcome::NoLegalTarget,
            StackResolutionOutcome::Countered,
        ] {
            let event = GameEvent::StackResolved {
                object_id: ObjectId(7),
                outcome,
            };
            let value = serde_json::to_value(&event).unwrap();
            assert_eq!(serde_json::from_value::<GameEvent>(value).unwrap(), event);
        }
        let legacy = serde_json::json!({"type": "StackResolved", "data": {"object_id": 7}});
        assert_eq!(
            serde_json::from_value::<GameEvent>(legacy.clone()).unwrap(),
            GameEvent::StackResolved {
                object_id: ObjectId(7),
                outcome: StackResolutionOutcome::Resolved
            }
        );
        let mut unknown = legacy;
        unknown["data"]["outcome"] = serde_json::json!("Unknown");
        assert!(serde_json::from_value::<GameEvent>(unknown).is_err());
    }

    #[test]
    fn extra_turn_created_serializes_with_normalized_record_identity() {
        let event = GameEvent::ExtraTurnCreated {
            player_id: PlayerId(2),
            anchor: PlayerId(5),
        };

        let json = serde_json::to_value(&event).unwrap();
        assert_eq!(json["type"], "ExtraTurnCreated");
        assert_eq!(json["data"]["player_id"], 2);
        assert_eq!(json["data"]["anchor"], 5);

        let round_tripped: GameEvent = serde_json::from_value(json).unwrap();
        assert_eq!(round_tripped, event);
    }

    #[test]
    fn ability_activated_kind_defaults_to_normal_for_legacy_state() {
        // CR 606.2: an older serialized `AbilityActivated` event predates the
        // `kind` field. `#[serde(default)]` must deserialize it as `Normal`,
        // never failing or silently treating it as `Loyalty`.
        let legacy = serde_json::json!({
            "type": "AbilityActivated",
            "data": { "player_id": 0, "source_id": 7 }
        });
        let event: GameEvent = serde_json::from_value(legacy).unwrap();
        match event {
            GameEvent::AbilityActivated {
                kind,
                departed_source_lki,
                trigger_state,
                stack_entry,
                activation_cost,
                ..
            } => {
                assert_eq!(kind, ActivatedAbilityKind::Normal);
                assert!(
                    departed_source_lki.is_none(),
                    "a legacy event predating the field carries no departed-source LKI"
                );
                assert_eq!(
                    trigger_state,
                    ActivationTriggerState::Pending,
                    "a legacy event is observed by ordinary collection"
                );
                assert_eq!(
                    stack_entry, None,
                    "a legacy event predating the field names no stack entry"
                );
                assert_eq!(
                    activation_cost,
                    BoundActivationCost::Unknown,
                    "CR 602.1a: a legacy event predating the field carries no bound cost"
                );
            }
            other => panic!("expected AbilityActivated, got {other:?}"),
        }
    }

    #[test]
    fn counter_added_instruction_lead_round_trips_and_defaults_for_legacy_events() {
        let mut event = GameEvent::CounterAdded {
            object_id: ObjectId(7),
            counter_type: CounterType::Plus1Plus1,
            count: 1,
            actor: PlayerId(1),
            instruction_lead: Some(InstructionLead(0)),
        };
        let mut json = serde_json::to_value(&event).unwrap();
        assert_eq!(json["data"]["instruction_lead"], 0);
        assert_eq!(
            serde_json::from_value::<GameEvent>(json.clone()).unwrap(),
            event
        );

        json["data"]
            .as_object_mut()
            .unwrap()
            .remove("instruction_lead");
        let GameEvent::CounterAdded {
            instruction_lead, ..
        } = &mut event
        else {
            unreachable!();
        };
        *instruction_lead = None;
        assert_eq!(
            serde_json::from_value::<GameEvent>(json.clone()).unwrap(),
            event
        );
        assert_eq!(serde_json::to_value(&event).unwrap(), json);
    }

    #[test]
    fn spell_cast_facts_preserve_zero_and_accept_legacy_events() {
        let event = GameEvent::SpellCast {
            card_id: CardId(1),
            controller: PlayerId(0),
            object_id: ObjectId(2),
            cast_mana_value: Some(4),
            cast_mana_spent: Some(0),
            cast_incarnation: Some(7),
            linked_exile: Vec::new(),
        };
        let mut json = serde_json::to_value(&event).unwrap();
        assert_eq!(json["data"]["cast_mana_spent"], 0);
        assert_eq!(
            serde_json::from_value::<GameEvent>(json.clone()).unwrap(),
            event
        );
        let data = json["data"].as_object_mut().unwrap();
        data.remove("cast_mana_spent");
        data.remove("cast_incarnation");
        let legacy: GameEvent = serde_json::from_value(json).unwrap();
        assert!(matches!(
            legacy,
            GameEvent::SpellCast {
                cast_mana_spent: None,
                cast_incarnation: None,
                cast_mana_value: Some(4),
                ..
            }
        ));
    }

    #[test]
    fn legacy_play_events_default_and_omit_linked_exile() {
        let legacy_spell = serde_json::json!({
            "type": "SpellCast",
            "data": { "card_id": 1, "controller": 0, "object_id": 2 },
        });
        let legacy_land = serde_json::json!({
            "type": "LandPlayed",
            "data": { "object_id": 3, "player_id": 0, "from_zone": "Exile" },
        });

        let spell: GameEvent = serde_json::from_value(legacy_spell.clone()).unwrap();
        let land: GameEvent = serde_json::from_value(legacy_land.clone()).unwrap();
        assert!(
            matches!(&spell, GameEvent::SpellCast { linked_exile, .. } if linked_exile.is_empty())
        );
        assert!(
            matches!(&land, GameEvent::LandPlayed { linked_exile, .. } if linked_exile.is_empty())
        );
        assert_eq!(serde_json::to_value(&spell).unwrap(), legacy_spell);
        assert_eq!(serde_json::to_value(&land).unwrap(), legacy_land);
    }

    #[test]
    fn ability_activated_kind_round_trips() {
        // CR 606.2 + CR 605.1a: the discriminator survives serialization.
        for kind in [
            ActivatedAbilityKind::Normal,
            ActivatedAbilityKind::Loyalty,
            ActivatedAbilityKind::Mana,
        ] {
            let event = GameEvent::AbilityActivated {
                player_id: PlayerId(1),
                source_id: ObjectId(9),
                kind,
                departed_source_lki: None,
                trigger_state: crate::types::events::ActivationTriggerState::Pending,
                stack_entry: None,
                activation_cost: BoundActivationCost::Unknown,
                loyalty_counters_removed: None,
            };
            let json = serde_json::to_value(&event).unwrap();
            let back: GameEvent = serde_json::from_value(json).unwrap();
            match back {
                GameEvent::AbilityActivated { kind: k, .. } => assert_eq!(k, kind),
                other => panic!("expected AbilityActivated, got {other:?}"),
            }
        }
    }

    #[test]
    fn ability_activated_loyalty_tally_preserves_zero_and_defaults_for_legacy_events() {
        let event = |loyalty_counters_removed| GameEvent::AbilityActivated {
            player_id: PlayerId(0),
            source_id: ObjectId(9),
            kind: ActivatedAbilityKind::Loyalty,
            departed_source_lki: None,
            trigger_state: ActivationTriggerState::Pending,
            stack_entry: Some(ObjectId(42)),
            activation_cost: BoundActivationCost::Unknown,
            loyalty_counters_removed,
        };
        for count in [Some(0), Some(3)] {
            let original = event(count);
            let wire = serde_json::to_value(&original).unwrap();
            assert_eq!(wire["data"]["loyalty_counters_removed"], count.unwrap());
            assert_eq!(serde_json::from_value::<GameEvent>(wire).unwrap(), original);
        }

        let mut legacy = serde_json::to_value(event(Some(3))).unwrap();
        legacy["data"]
            .as_object_mut()
            .unwrap()
            .remove("loyalty_counters_removed");
        assert!(matches!(
            serde_json::from_value::<GameEvent>(legacy).unwrap(),
            GameEvent::AbilityActivated {
                loyalty_counters_removed: None,
                ..
            }
        ));
    }

    #[test]
    fn ability_activated_stack_entry_round_trips_and_defaults_to_none() {
        // CR 602.2a: the stack object a stack-using activation created survives
        // serialization, and a mana activation's absent entry is omitted.
        let event = |stack_entry| GameEvent::AbilityActivated {
            player_id: PlayerId(1),
            source_id: ObjectId(9),
            kind: ActivatedAbilityKind::Normal,
            departed_source_lki: None,
            trigger_state: ActivationTriggerState::Pending,
            stack_entry,
            activation_cost: BoundActivationCost::Unknown,
            loyalty_counters_removed: None,
        };
        let named = event(Some(ObjectId(42)));
        let json = serde_json::to_value(&named).unwrap();
        assert_eq!(json["data"]["stack_entry"], 42);
        let back: GameEvent = serde_json::from_value(json).unwrap();
        assert_eq!(back, named);

        let json = serde_json::to_value(event(None)).unwrap();
        assert!(
            json["data"].get("stack_entry").is_none(),
            "an activation that used no stack omits the key"
        );
    }

    #[test]
    fn ability_activated_activation_cost_round_trips_and_is_omitted_when_unknown() {
        // CR 602.1a + CR 605.3: the activation's bound cost survives
        // serialization for a mana ability's `{X}, {T}, Sacrifice` cost and for a
        // cost-less definition; an event with no binding omits the key.
        let event = |activation_cost| GameEvent::AbilityActivated {
            player_id: PlayerId(1),
            source_id: ObjectId(9),
            kind: ActivatedAbilityKind::Mana,
            departed_source_lki: None,
            trigger_state: ActivationTriggerState::Pending,
            stack_entry: None,
            activation_cost,
            loyalty_counters_removed: None,
        };
        let x_cost = AbilityCost::Composite {
            costs: vec![
                AbilityCost::Mana {
                    cost: ManaCost::Cost {
                        shards: vec![super::super::mana::ManaCostShard::X],
                        generic: 0,
                    },
                },
                AbilityCost::Tap,
                AbilityCost::Sacrifice(super::super::ability::SacrificeCost::count(
                    TargetFilter::SelfRef,
                    1,
                )),
            ],
        };
        for cost in [
            BoundActivationCost::Cost(Box::new(x_cost)),
            BoundActivationCost::Costless,
        ] {
            let original = event(cost);
            let json = serde_json::to_value(&original).unwrap();
            assert!(
                json["data"].get("activation_cost").is_some(),
                "a bound cost is always serialized"
            );
            let back: GameEvent = serde_json::from_value(json).unwrap();
            assert_eq!(back, original);
        }

        let json = serde_json::to_value(event(BoundActivationCost::Unknown)).unwrap();
        assert!(
            json["data"].get("activation_cost").is_none(),
            "an event with no bound cost omits the key"
        );
    }

    #[test]
    fn ability_activated_fixed_count_exile_cost_round_trips() {
        // A production-shaped activation event carrying a fixed-count exile
        // cost (Psychatog's "Exile two cards from your graveyard") round-trips
        // through serde_json. serde_json decodes the count via `visit_u64`; the
        // WASM `visit_i64` arm is covered by phase-ast's
        // `exile_cost_count_accepts_wasm_integer_dispatch`.
        let original = GameEvent::AbilityActivated {
            player_id: PlayerId(1),
            source_id: ObjectId(9),
            kind: ActivatedAbilityKind::Mana,
            departed_source_lki: None,
            trigger_state: ActivationTriggerState::Pending,
            stack_entry: None,
            activation_cost: BoundActivationCost::Cost(Box::new(AbilityCost::Exile {
                count: 2,
                zone: Some(Zone::Graveyard),
                filter: None,
            })),
            loyalty_counters_removed: None,
        };
        let json = serde_json::to_value(&original).unwrap();
        assert_eq!(json["data"]["activation_cost"]["Cost"]["count"], 2);
        let back: GameEvent = serde_json::from_value(json).unwrap();
        assert_eq!(back, original);
    }

    #[test]
    fn bound_activation_cost_of_definition_distinguishes_unknown_costless_and_cost() {
        // CR 602.1a: no binding is `Unknown`; a bound definition without a cost
        // is `Costless`, never confused with `Unknown`; otherwise its cost.
        use super::super::ability::{AbilityKind, Effect, QuantityExpr};
        assert_eq!(
            BoundActivationCost::of_definition(None),
            BoundActivationCost::Unknown
        );
        let costless = AbilityDefinition::new(
            AbilityKind::Activated,
            Effect::Draw {
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Controller,
            },
        );
        assert_eq!(
            BoundActivationCost::of_definition(Some(&costless)),
            BoundActivationCost::Costless
        );
        let tapped = costless.clone().cost(AbilityCost::Tap);
        assert_eq!(
            BoundActivationCost::of_definition(Some(&tapped)),
            BoundActivationCost::Cost(Box::new(AbilityCost::Tap))
        );
    }

    #[test]
    fn zone_changed_serializes_all_fields() {
        let event = GameEvent::ZoneChanged {
            object_id: ObjectId(5),
            from: Some(Zone::Hand),
            to: Zone::Battlefield,
            record: Box::new(ZoneChangeRecord {
                departed_face_down: None,
                name: "Test".to_string(),
                ..ZoneChangeRecord::test_minimal(ObjectId(5), Some(Zone::Hand), Zone::Battlefield)
            }),
        };
        let json = serde_json::to_value(&event).unwrap();
        assert_eq!(json["type"], "ZoneChanged");
        assert_eq!(json["data"]["from"], "Hand");
        assert_eq!(json["data"]["to"], "Battlefield");
        assert_eq!(json["data"]["record"]["name"], "Test");
    }

    #[test]
    fn game_over_with_winner_roundtrips() {
        let event = GameEvent::GameOver {
            winner: Some(PlayerId(1)),
        };
        let serialized = serde_json::to_string(&event).unwrap();
        let deserialized: GameEvent = serde_json::from_str(&serialized).unwrap();
        assert_eq!(event, deserialized);
    }

    #[test]
    fn game_over_without_winner_roundtrips() {
        let event = GameEvent::GameOver { winner: None };
        let serialized = serde_json::to_string(&event).unwrap();
        let deserialized: GameEvent = serde_json::from_str(&serialized).unwrap();
        assert_eq!(event, deserialized);
    }

    #[test]
    fn damage_dealt_event_roundtrips() {
        use crate::types::ability::TargetRef;
        let event = GameEvent::DamageDealt {
            source_id: ObjectId(1),
            target: TargetRef::Player(PlayerId(0)),
            amount: 3,
            is_combat: false,
            excess: 0,
            source_incarnation: None,
            target_incarnation: None,
        };
        let serialized = serde_json::to_string(&event).unwrap();
        let deserialized: GameEvent = serde_json::from_str(&serialized).unwrap();
        assert_eq!(event, deserialized);
    }

    #[test]
    fn effect_resolved_event_roundtrips() {
        let event = GameEvent::EffectResolved {
            kind: EffectKind::DealDamage,
            source_id: ObjectId(5),
            subject: None,
        };
        let serialized = serde_json::to_string(&event).unwrap();
        let deserialized: GameEvent = serde_json::from_str(&serialized).unwrap();
        assert_eq!(event, deserialized);
    }

    #[test]
    fn combat_damage_dealt_to_player_roundtrips() {
        let event = GameEvent::CombatDamageDealtToPlayer {
            player_id: PlayerId(1),
            source_amounts: vec![(ObjectId(10), 3), (ObjectId(11), 4)],
            total_damage: 7,
            source_incarnations: vec![],
        };
        let serialized = serde_json::to_string(&event).unwrap();
        let deserialized: GameEvent = serde_json::from_str(&serialized).unwrap();
        assert_eq!(event, deserialized);
    }

    #[test]
    fn power_toughness_changed_roundtrips() {
        let event = GameEvent::PowerToughnessChanged {
            object_id: ObjectId(7),
            incarnation: Some(0),
            kind: PowerToughnessChangeKind::LayerReevaluation,
            power: 5,
            toughness: 6,
            power_delta: 2,
            toughness_delta: 2,
        };
        let serialized = serde_json::to_string(&event).unwrap();
        let deserialized: GameEvent = serde_json::from_str(&serialized).unwrap();
        assert_eq!(event, deserialized);
    }

    // ---------------------------------------------------------------------
    // EventObjectSnapshot::classify_filter_shape — the reach gate.
    //
    // The classifier is exhaustive by construction (no wildcard arm), so a new
    // engine TargetFilter/FilterProp/TypeFilter variant is a compile error rather
    // than a silent `Unsupported`. These tests pin the *semantics* the compiler
    // cannot check: which shapes are answerable, which are decided-false, and how
    // composites fold.
    // ---------------------------------------------------------------------
    use super::super::ability::{ControllerRef, TypeFilter, TypedFilter};
    use EventObjectFilterSupport::{PermanentDomainFalse, Supported, Unsupported};

    fn classify(f: &TargetFilter) -> EventObjectFilterSupport {
        EventObjectSnapshot::classify_filter_shape(f)
    }

    /// Positive reach guard. This is the ONLY `valid_card` shape any Connives trigger
    /// in the card pool actually emits today (glorious purpose / iron monger, sadistic
    /// tycoon / ultron, unlimited — 3 cards out of a 35,396-card corpus, verified
    /// 2026-07-12). If this ever classifies as anything but `Supported`, every live
    /// connive card has stopped being matchable.
    ///
    /// A negative test without this guard would be vacuous: it would pass just as
    /// happily if the classifier rejected everything.
    #[test]
    fn live_connives_subject_shape_is_supported() {
        let live = TargetFilter::Typed(TypedFilter {
            type_filters: vec![TypeFilter::Creature],
            controller: Some(ControllerRef::You),
            properties: vec![],
        });
        assert_eq!(classify(&live), Supported);
    }

    /// The subject grammar is shared with ~15 other trigger modes (Mutates, Exploits,
    /// Explores, Evolves, ...), so a property suffix is one Oracle word away from being
    /// reachable on a Connives subject. Properties answerable from the embedded snapshot
    /// must classify `Supported` *before* such a card prints.
    #[test]
    fn snapshot_answerable_properties_are_supported() {
        for prop in [
            FilterProp::Tapped,
            FilterProp::Token,
            FilterProp::Another,
            FilterProp::EnteredThisTurn,
            FilterProp::Attacking {
                scope: Default::default(),
                defender: None,
            },
            FilterProp::SaddledSource,
            FilterProp::HasNoAbilities,
        ] {
            let f = TargetFilter::Typed(TypedFilter {
                type_filters: vec![TypeFilter::Creature],
                controller: Some(ControllerRef::You),
                properties: vec![prop.clone()],
            });
            assert_eq!(
                classify(&f),
                Supported,
                "{prop:?} must be snapshot-answerable"
            );
        }
    }

    /// `PermanentDomainFalse` is a *decided false*, not a coverage gap: CR 701.50a
    /// connives a permanent, so stack-only predicates and the exile-link selector can
    /// never hold — and must not be confused with "we cannot answer this".
    #[test]
    fn permanent_domain_shapes_are_decided_false_not_gaps() {
        assert_eq!(
            classify(&TargetFilter::ExiledBySource),
            PermanentDomainFalse
        );
        assert_eq!(classify(&TargetFilter::StackSpell), PermanentDomainFalse);
        // Player-axis selectors are false on the object axis.
        assert_eq!(classify(&TargetFilter::Player), PermanentDomainFalse);

        let stack_prop = TargetFilter::Typed(TypedFilter {
            type_filters: vec![TypeFilter::Creature],
            controller: None,
            properties: vec![FilterProp::HasSingleTarget],
        });
        assert_eq!(classify(&stack_prop), PermanentDomainFalse);

        // CR 722.3d: a prepare spell is only ever a Stack-zone object.
        let prepare_spell = TargetFilter::Typed(TypedFilter {
            type_filters: vec![TypeFilter::Creature],
            controller: None,
            properties: vec![FilterProp::PrepareSpell],
        });
        assert_eq!(classify(&prepare_spell), PermanentDomainFalse);
    }

    /// A shape that needs a live candidate lookup is `Unsupported` — the signal that the
    /// snapshot and its evaluator must be extended in the same change.
    #[test]
    fn live_lookup_shapes_are_unsupported() {
        assert_eq!(classify(&TargetFilter::LastCreated), Unsupported);

        let needs_live = TargetFilter::Typed(TypedFilter {
            type_filters: vec![TypeFilter::Creature],
            controller: None,
            properties: vec![FilterProp::WasKicked],
        });
        assert_eq!(classify(&needs_live), Unsupported);
    }

    /// CR 701.15b/c: goad is a designation on the LIVE permanent, not a fact the event
    /// snapshot / zone-change record carries — the runtime fail-closes it. The reach-gate
    /// classifier must AGREE: a goaded event-subject filter is `Unsupported`, so a future
    /// card that reaches it fails the gate loudly instead of silently certifying ungoaded.
    /// Revert-probe: returning Goaded to the Supported group (its state on head e3448a3c3)
    /// makes classify yield Supported, flipping this assertion.
    #[test]
    fn goaded_subject_filter_is_unsupported() {
        let goaded = TargetFilter::Typed(TypedFilter {
            type_filters: vec![TypeFilter::Creature],
            controller: None,
            properties: vec![FilterProp::Goaded],
        });
        assert_eq!(classify(&goaded), Unsupported);
    }

    /// CR 722.3a: prepared is a designation on the LIVE permanent. The
    /// departure ledger now carries it (`LKISnapshot` / `ZoneChangeRecord::
    /// was_prepared`, read by the runtime), but the event-subject projection
    /// (`EventObjectSnapshot`) still does not. The reach-gate classifier must
    /// AGREE: a prepared event-subject filter is `Unsupported`, so a future
    /// card that reaches it fails the gate loudly instead of silently
    /// certifying unprepared.
    /// Revert-probe: returning Prepared to the Supported group makes classify
    /// yield Supported, flipping this assertion.
    #[test]
    fn prepared_subject_filter_is_unsupported() {
        let prepared = TargetFilter::Typed(TypedFilter {
            type_filters: vec![TypeFilter::Creature],
            controller: None,
            properties: vec![FilterProp::Prepared],
        });
        assert_eq!(classify(&prepared), Unsupported);
    }

    /// `Unsupported` dominates a composite: if one branch cannot be answered, the whole
    /// filter cannot be. Getting this backwards would let an unanswerable filter through
    /// the gate and be silently evaluated as `false` at runtime.
    #[test]
    fn unsupported_dominates_composites() {
        let mixed = TargetFilter::Or {
            filters: vec![TargetFilter::Any, TargetFilter::LastCreated],
        };
        assert_eq!(classify(&mixed), Unsupported);

        let all_answerable = TargetFilter::Or {
            filters: vec![TargetFilter::Any, TargetFilter::SelfRef],
        };
        assert_eq!(classify(&all_answerable), Supported);
    }

    /// Conjunction and disjunction fold `PermanentDomainFalse` differently, and conflating
    /// them is a live bug: a `Typed` filter's types and properties are combined with
    /// `.all()` by the runtime evaluator, so ONE domain-false conjunct decides the whole
    /// filter false (`false && x == false`). A disjunction needs *every* branch to be
    /// domain-false before it is (`false || x == x`).
    ///
    /// Caught in review: folding `And`/`Typed` with the disjunction rule reported
    /// `Typed { Creature, props: [HasSingleTarget] }` as `Supported` — claiming the engine
    /// could meaningfully evaluate "a creature that has a single target" against a
    /// permanent, when CR 701.50a guarantees it is simply false.
    #[test]
    fn conjunction_and_disjunction_fold_domain_false_differently() {
        let one_false_conjunct = TargetFilter::And {
            filters: vec![TargetFilter::Any, TargetFilter::ExiledBySource],
        };
        assert_eq!(classify(&one_false_conjunct), PermanentDomainFalse);

        let one_false_disjunct = TargetFilter::Or {
            filters: vec![TargetFilter::Any, TargetFilter::ExiledBySource],
        };
        assert_eq!(classify(&one_false_disjunct), Supported);
    }

    /// A composite of only domain-false children is itself domain-false; mixing in one
    /// answerable child makes a *disjunction* answerable (the false child just contributes
    /// `false`).
    #[test]
    fn domain_false_folds_but_does_not_poison() {
        let all_false = TargetFilter::Or {
            filters: vec![TargetFilter::Player, TargetFilter::ExiledBySource],
        };
        assert_eq!(classify(&all_false), PermanentDomainFalse);

        let mixed = TargetFilter::Or {
            filters: vec![TargetFilter::Player, TargetFilter::SelfRef],
        };
        assert_eq!(classify(&mixed), Supported);
    }

    /// Negating a decided-false yields a decided-*true* — still answerable. Only an
    /// unanswerable inner shape stays unanswerable through a `Not`.
    #[test]
    fn negation_of_domain_false_is_answerable() {
        let not_exiled = TargetFilter::Not {
            filter: Box::new(TargetFilter::ExiledBySource),
        };
        assert_eq!(classify(&not_exiled), Supported);

        let not_unsupported = TargetFilter::Not {
            filter: Box::new(TargetFilter::LastCreated),
        };
        assert_eq!(classify(&not_unsupported), Unsupported);
    }

    /// Composites recurse rather than bottoming out at the top level.
    #[test]
    fn classification_recurses_into_nested_composites() {
        let nested = TargetFilter::And {
            filters: vec![
                TargetFilter::Any,
                TargetFilter::Or {
                    filters: vec![
                        TargetFilter::SelfRef,
                        TargetFilter::Not {
                            filter: Box::new(TargetFilter::LastCreated),
                        },
                    ],
                },
            ],
        };
        assert_eq!(classify(&nested), Unsupported);
    }

    fn object_ids_named_by(event: &mut GameEvent) -> Vec<ObjectId> {
        let mut ids = Vec::new();
        event.for_each_object_id_mut(RecordIdReach::Whole, &mut |id| ids.push(*id), &mut |_| {});
        ids
    }

    fn zone_change_naming_hidden_card() -> GameEvent {
        let mut record = ZoneChangeRecord::test_minimal(ObjectId(7), Some(Zone::Hand), Zone::Exile);
        record.co_departed = vec![ObjectId(7), ObjectId(8)];
        record.block_pairs = vec![BlockHistoryPair {
            blocker: ObjectIncarnationRef::of(ObjectId(7), 1),
            attacker: ObjectIncarnationRef::of(ObjectId(9), 1),
        }];
        record.attached_to = Some(AttachTarget::Object(ObjectId(7)));
        GameEvent::ZoneChanged {
            object_id: ObjectId(7),
            from: Some(Zone::Hand),
            to: Zone::Exile,
            record: Box::new(record),
        }
    }

    fn replace_object_id(event: &mut GameEvent, hidden: ObjectId, replacement: ObjectId) {
        event.for_each_object_id_mut(
            RecordIdReach::Whole,
            &mut |id| {
                if *id == hidden {
                    *id = replacement;
                }
            },
            &mut |_| {},
        );
    }

    /// CR 400.2: a hidden card's id is named by the event and by its zone-change record.
    #[test]
    fn zone_changed_visits_event_and_record_object_ids() {
        let mut event = zone_change_naming_hidden_card();
        assert_eq!(
            object_ids_named_by(&mut event),
            vec![
                ObjectId(7),
                ObjectId(7),
                ObjectId(7),
                ObjectId(9),
                ObjectId(7),
                ObjectId(8),
                ObjectId(7),
            ]
        );

        replace_object_id(&mut event, ObjectId(7), ObjectId(0));

        assert!(!object_ids_named_by(&mut event).contains(&ObjectId(7)));
        let GameEvent::ZoneChanged {
            object_id, record, ..
        } = &event
        else {
            panic!("expected ZoneChanged");
        };
        assert_eq!(*object_id, ObjectId(0));
        assert_eq!(record.object_id, ObjectId(0));
        assert_eq!(record.co_departed, vec![ObjectId(0), ObjectId(8)]);
        assert_eq!(record.block_pairs[0].attacker.object_id, ObjectId(9));
    }

    #[test]
    fn attackers_declared_visits_attackers_and_attacked_permanents() {
        let mut event = GameEvent::AttackersDeclared {
            attacker_ids: vec![ObjectId(7), ObjectId(8)],
            defending_player: PlayerId(1),
            attacks: vec![
                (ObjectId(7), AttackTarget::Planeswalker(ObjectId(9))),
                (ObjectId(8), AttackTarget::Player(PlayerId(1))),
            ],
            declaration_records: Vec::new(),
        };

        replace_object_id(&mut event, ObjectId(7), ObjectId(0));

        assert_eq!(
            object_ids_named_by(&mut event),
            vec![
                ObjectId(0),
                ObjectId(8),
                ObjectId(0),
                ObjectId(9),
                ObjectId(8),
            ]
        );
    }

    /// CR 603.2: a triggered ability retains the event that caused it.
    #[test]
    fn ability_triggered_visits_its_cause_events() {
        let mut event = GameEvent::AbilityTriggered {
            stack_entry: Some(ObjectId(10)),
            source_id: ObjectId(11),
            controller: PlayerId(0),
            origin: TriggeredAbilityOrigin::SourceAbility,
            causes: vec![zone_change_naming_hidden_card()],
        };

        replace_object_id(&mut event, ObjectId(7), ObjectId(0));

        let ids = object_ids_named_by(&mut event);
        assert_eq!(&ids[..2], &[ObjectId(10), ObjectId(11)]);
        assert!(ids.contains(&ObjectId(8)));
        assert!(!ids.contains(&ObjectId(7)));
    }

    #[test]
    fn target_ref_object_is_visited_and_player_is_not() {
        let mut targeted_object = GameEvent::DamageDealt {
            source_id: ObjectId(3),
            target: TargetRef::Object(ObjectId(7)),
            amount: 2,
            is_combat: false,
            excess: 0,
            source_incarnation: None,
            target_incarnation: None,
        };
        replace_object_id(&mut targeted_object, ObjectId(7), ObjectId(0));
        assert_eq!(
            object_ids_named_by(&mut targeted_object),
            vec![ObjectId(3), ObjectId(0)]
        );

        let mut targeted_player = GameEvent::DamageDealt {
            source_id: ObjectId(3),
            target: TargetRef::Player(PlayerId(1)),
            amount: 2,
            is_combat: false,
            excess: 0,
            source_incarnation: None,
            target_incarnation: None,
        };
        assert_eq!(object_ids_named_by(&mut targeted_player), vec![ObjectId(3)]);
    }
}

#[cfg(test)]
mod attacked_referent_snapshot_tests {
    use super::*;

    /// CR 506.3: needs live combat state and may be a planeswalker permanent, so the
    /// Connive snapshot gate refuses it rather than answering false.
    #[test]
    fn attacked_referent_is_unsupported_for_a_snapshot_subject() {
        assert!(matches!(
            EventObjectSnapshot::classify_filter_shape(&TargetFilter::AttackedPlayerOrPlaneswalker),
            EventObjectFilterSupport::Unsupported
        ));
        assert!(matches!(
            EventObjectSnapshot::classify_filter_shape(&TargetFilter::DefendingPlayer {
                reading: AttackRelationReading::Current
            }),
            EventObjectFilterSupport::PermanentDomainFalse
        ));
    }
}

#[cfg(test)]
mod pt_wire_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn power_toughness_json_preserves_every_i32_difference() {
        // Grizzly Bears (textless 2/2) identity; cached extremes are representation fixtures,
        // not a claim of a living creature with negative toughness.
        for (old, new) in [
            (-1, i32::MAX),
            (i32::MAX, -2),
            (i32::MIN, i32::MAX),
            (i32::MAX, i32::MIN),
            (i32::MAX, -1),
        ] {
            let delta = i64::from(new) - i64::from(old);
            for kind in ["LayerReevaluation", "BoundaryPresentation"] {
                for stamp in [None, Some(0_u64), Some(7)] {
                    let mut data = json!({"object_id": 7, "kind": kind,
                        "power": new, "toughness": old, "power_delta": delta, "toughness_delta": -delta});
                    if let Some(stamp) = stamp {
                        data["incarnation"] = json!(stamp);
                    }
                    let wire = json!({"type": "PowerToughnessChanged", "data": data});
                    let event: GameEvent =
                        serde_json::from_value(wire.clone()).expect("exact i64 deltas decode");
                    assert_eq!(serde_json::to_value(event).unwrap(), wire);
                    assert_eq!(i64::from(new) - delta, i64::from(old));
                }
            }
        }
        let legacy: GameEvent = serde_json::from_value(json!({
            "type":"PowerToughnessChanged",
            "data":{"object_id":7,"power":5,"toughness":5,"power_delta":3,"toughness_delta":3}
        }))
        .unwrap();
        let wire = serde_json::to_value(legacy).unwrap();
        assert_eq!(wire["data"]["kind"], "LayerReevaluation");
        assert!(wire["data"].get("incarnation").is_none());
    }
}

#[cfg(test)]
mod damage_result_source_tests {
    use super::*;

    /// Trigger ordering and loop detection compare events: the named damage
    /// source must not tell two equal losses, or two equal lifelink gains (CR 120.3f),
    /// apart, while the amount still does.
    #[test]
    fn life_changed_equality_ignores_the_damage_source_but_not_the_amount() {
        let loss = |amount, source| GameEvent::LifeChanged {
            player_id: PlayerId(0),
            amount,
            new_total: Default::default(),
            damage_source: DamageResultSource(source),
        };
        assert_eq!(loss(-2, Some(ObjectId(7))), loss(-2, Some(ObjectId(8))));
        assert_eq!(loss(-2, Some(ObjectId(7))), loss(-2, None));
        assert_ne!(loss(-2, Some(ObjectId(7))), loss(-3, Some(ObjectId(7))));
        // A lifelink gain names its source the same way and is compared the same way.
        assert_eq!(loss(2, Some(ObjectId(7))), loss(2, Some(ObjectId(8))));
        assert_eq!(loss(2, Some(ObjectId(7))), loss(2, None));
        assert_ne!(loss(2, Some(ObjectId(7))), loss(3, Some(ObjectId(7))));
    }

    /// CR 120.3f: a life change that is not the result of damage omits the key on the
    /// wire, and a lifelink gain names its source and round-trips with it.
    #[test]
    fn an_unnamed_life_change_omits_the_damage_source_key_and_a_named_gain_round_trips() {
        let gain = |source| GameEvent::LifeChanged {
            player_id: PlayerId(0),
            amount: 2,
            new_total: Default::default(),
            damage_source: DamageResultSource(source),
        };
        let unnamed = serde_json::to_value(gain(None)).expect("an unnamed change serializes");
        assert!(
            unnamed["data"].get("damage_source").is_none(),
            "an unnamed change omits the key: {unnamed}"
        );
        let named = serde_json::to_value(gain(Some(ObjectId(7)))).expect("a named gain serializes");
        assert_eq!(
            named["data"]["damage_source"],
            serde_json::json!(ObjectId(7))
        );
        let GameEvent::LifeChanged { damage_source, .. } =
            serde_json::from_value(named).expect("a named gain decodes")
        else {
            panic!("a LifeChanged stays a LifeChanged");
        };
        assert_eq!(damage_source.0, Some(ObjectId(7)));
    }
}
