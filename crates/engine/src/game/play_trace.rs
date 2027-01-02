//! CR 733.2a: the play trace — every play and answer every player makes in the current step, and
//! the spans it carries past that step (CR 500.7, CR 500.8), keyed by the ability made, which
//! names the candidate periods a shortcut may repeat.
//!
//! The trace records at the outermost `apply()` boundary, a triggered ability's resolution at
//! the priority pass that resolves it, and names candidates at the base's priority window
//! (`engine::reconcile_loop_shortcut`), where the producer asks the confirmer about each span.

use std::cell::Cell;
use std::collections::BTreeSet;

use crate::analysis::ability_graph::{
    candidate_cycles_from_sources, object_sources, AbilitySlot, AbilitySource, SourceKey,
};
use crate::analysis::resource::ResourceAxis;
use crate::game::engine::in_simulation_probe;
use crate::game::game_object::GameObject;
use crate::game::period_confirm::{Approach, AwaitedCrossing};
use crate::types::ability::{
    AbilityDefinition, AbilityKind, DelayedAbilityOrigin, ObjectSelectionCardinality,
    TriggerDefinitionOccurrenceRef, TriggerDefinitionRef, TriggerPrintedOrigin,
};
use crate::types::actions::GameAction;
use crate::types::card::PrintedCardRef;
use crate::types::game_state::{
    printed_trigger_origin, ActionDisposition, GameState, PayCostKind, PriorityOut,
    ReplacementChoiceKind, RetargetScope, StackEntry, StackEntryKind, WaitingFor,
};
use crate::types::identifiers::ObjectId;
use crate::types::mana::ManaType;
use crate::types::phase::Phase;
use crate::types::player::PlayerId;
use crate::types::zones::Zone;

/// Increments the test-support meter; compiled out of every other build.
macro_rules! meter {
    ($($field:ident += $amount:expr),+ $(,)?) => {
        #[cfg(feature = "test-support")]
        crate::game::perf_counters::record_play_trace(|counters| {
            $(counters.$field += $amount;)+
        });
    };
}

thread_local! {
    /// How many action boundaries enclose the current point on this thread.
    static BOUNDARY_DEPTH: Cell<u32> = const { Cell::new(0) };
}

/// RAII guard held for one action boundary; restores the enclosing depth on drop.
#[must_use]
pub(crate) struct BoundaryDepth;

impl BoundaryDepth {
    pub(crate) fn enter() -> Self {
        let depth = BOUNDARY_DEPTH.with(|d| {
            let depth = d.get() + 1;
            d.set(depth);
            depth
        });
        if in_simulation_probe() {
            meter!(probe_entries += 1);
        } else if depth == 1 {
            meter!(boundary_entries += 1);
        } else {
            meter!(nested_applies += 1);
        }
        BoundaryDepth
    }
}

impl Drop for BoundaryDepth {
    fn drop(&mut self) {
        BOUNDARY_DEPTH.with(|d| d.set(d.get() - 1));
    }
}

/// The one gate every hook reads: a sampling mode, outside any probe, at the outermost boundary.
/// A deeper apply is the engine completing the outer choice, which replaying that choice
/// reproduces, so it records nothing.
pub(crate) fn recording(state: &GameState) -> bool {
    state.records_loops() && !in_simulation_probe() && BOUNDARY_DEPTH.with(Cell::get) == 1
}

/// CR 500.2: the window is the step (a phase without steps is one window); an empty stack does
/// not end it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct WindowKey {
    turn: u32,
    phase: Phase,
    step_start: u32,
    /// How many turns have begun in the game; a skipped turn never begins.
    turns_begun: u32,
}

impl WindowKey {
    pub(crate) fn of(state: &GameState) -> Self {
        Self {
            turn: state.turn_number,
            phase: state.phase,
            step_start: state.steps_started_this_turn.count(state.phase),
            turns_begun: state.players.iter().map(|p| p.turns_taken).sum(),
        }
    }

    pub(crate) fn turn(self) -> u32 {
        self.turn
    }

    pub(crate) fn phase(self) -> Phase {
        self.phase
    }
}

/// How far past its step a period may run before it comes round again.
#[derive(
    Clone,
    Copy,
    Debug,
    Default,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    serde::Serialize,
    serde::Deserialize,
)]
pub enum PeriodReach {
    /// CR 500.2: within the step it began in.
    #[default]
    InStep,
    /// CR 500.8: into a later combat phase of the same turn.
    Combat,
    /// CR 500.7: into a later turn its controller takes.
    ExtraTurn,
}

impl PeriodReach {
    /// The reach of an Engine B candidate pumping `unbounded`; `None` for one that stays in a step.
    fn of_axes(unbounded: &[ResourceAxis]) -> Option<Self> {
        if unbounded.contains(&ResourceAxis::ExtraTurns) {
            Some(Self::ExtraTurn)
        } else if unbounded.contains(&ResourceAxis::CombatPhases) {
            Some(Self::Combat)
        } else {
            None
        }
    }

    /// Whether a span carried from a window of `from` still runs at `state`'s window `to`: a
    /// combat span within its turn (CR 500.8), an extra-turn span unless another player's turn
    /// began (CR 500.7).
    fn survives(self, seat: PlayerId, from: WindowKey, to: WindowKey, state: &GameState) -> bool {
        match self {
            Self::InStep => false,
            Self::Combat => to.turn == from.turn,
            // Counted, not read off the active player, because a turn can pass with no window
            // between `from` and `to`.
            Self::ExtraTurn => {
                to.turns_begun == from.turns_begun
                    || (state.active_player == seat && to.turns_begun == from.turns_begun + 1)
            }
        }
    }
}

/// Where a named span's entries live.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpanSource {
    /// The current window's trace.
    Window,
    /// The current window's named carried span at this index.
    Carried(usize),
}

/// A period begun in an earlier window: the entries from its key's last occurrence there on, or
/// from the window's first entry for an extra-turn period.
#[derive(Clone, Debug)]
struct CarriedSpan {
    key: NodeKey,
    seat: PlayerId,
    reach: PeriodReach,
    trace: PlayTrace,
}

/// The source keys of a seat's objects outside its library, and the keys of the Engine B candidates
/// over them that run past a step, with each one's reach.
#[derive(Clone, Debug, Default)]
struct CarryingIndex {
    faces: Vec<SourceKey>,
    keys: Vec<(NodeKey, PeriodReach)>,
    /// The keys of the carried cycles whose members are all triggers.
    answered: Vec<NodeKey>,
}

impl CarryingIndex {
    #[expect(clippy::disallowed_methods, reason = "loop reach rank")]
    fn reach(&self, key: &NodeKey) -> Option<PeriodReach> {
        self.keys
            .iter()
            .filter(|(carried, _)| carried == key)
            .map(|(_, reach)| *reach)
            .max()
    }
}

/// The ability a play or resolution made, by its definition (CR 400.7: never the object).
#[derive(Clone, Debug, PartialEq, Eq)]
enum NodeKey {
    /// CR 117.1a: a cast of the card with this printed identity.
    Cast(PrintedCardRef),
    /// CR 117.1b + CR 602.2: an activated ability, by its definition.
    Activated(Box<AbilityDefinition>),
    /// CR 305.6: a basic land type's intrinsic "{T}: Add [mana symbol]."
    IntrinsicMana(ManaType),
    /// An activated keyword ability whose definition is the keyword on the printed card.
    KeywordActivated {
        printed: PrintedCardRef,
        kind: KeywordActivation,
    },
    /// CR 603.3: a printed triggered ability, on the card and on every copy of it.
    Triggered(TriggerPrintedOrigin),
    /// CR 603.7a: a delayed triggered ability, by its creator and what it was created to do.
    Delayed(Box<DelayedAbilityOrigin>),
    /// Any other trigger occurrence keys only itself, so it names no repeat it cannot prove.
    TriggeredOccurrence(TriggerDefinitionRef),
    /// A play or resolution with no identity: the trace index it was recorded at.
    Unkeyed(usize),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum KeywordActivation {
    /// CR 702.6a: equip.
    Equip,
    /// CR 702.122a: crew.
    Crew,
    /// CR 702.184a: station.
    Station,
    /// CR 702.171a: saddle.
    Saddle,
    /// CR 702.49a: ninjutsu.
    Ninjutsu,
}

/// The object a play's legality read asks about: an `ObjectId` persists across zones, except
/// that a token that left the battlefield has ceased to exist (CR 111.7).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlayLocus {
    Cast(ObjectId),
    Activate(ObjectId, usize),
    Mana(ObjectId, Option<usize>),
    /// No single-play authority reads it; it is named only by a repeat.
    Unread,
}

/// Whether the instruction an answer responds to let its chooser decline or choose none.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum AnswerOptionality {
    Optional,
    #[default]
    Mandatory,
}

/// Whether an entry was made at priority or at another prompt, such as a mana ability activated
/// during a payment (CR 605.3a).
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum PromptClass {
    Priority,
    Other,
}

/// Where an object-moving cost sends its objects, and the zones the moved objects arrived in
/// (CR 400.7), sorted; a replacement may send them elsewhere (CR 614.6).
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CostMove {
    pub destination: Zone,
    /// `None` for an object that no longer exists.
    pub arrivals: Vec<Option<Zone>>,
    /// CR 400.7: the name of each object the answer chose, in its order, read before it moved,
    /// since a moved object is a new one and a token that left the battlefield is gone.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub chosen: Vec<String>,
}

/// Where an object-moving cost sends the objects it chooses; `None` for a cost that moves none.
fn cost_destination(kind: &PayCostKind) -> Option<Zone> {
    match kind {
        // CR 701.21a + CR 701.9a: sacrificed and discarded objects go to the graveyard.
        PayCostKind::Sacrifice | PayCostKind::Discard => Some(Zone::Graveyard),
        // CR 701.13a: an exiled object goes to exile.
        PayCostKind::ExileFromZone { .. }
        | PayCostKind::ExileMaterials { .. }
        | PayCostKind::ExilePermanent { .. }
        | PayCostKind::ExileFromManaZone { .. }
        | PayCostKind::ExileAggregate { .. }
        | PayCostKind::Behold {
            action: crate::types::ability::BeholdCostAction::ExileChosen,
        } => Some(Zone::Exile),
        PayCostKind::ReturnToHand => Some(Zone::Hand),
        PayCostKind::PutIntoLibrary { .. } => Some(Zone::Library),
        PayCostKind::Reveal { shared_quality: _ }
        | PayCostKind::UnattachFrom { .. }
        | PayCostKind::PutCounters { .. }
        | PayCostKind::RemoveCounter { .. }
        | PayCostKind::TapCreatures { .. }
        | PayCostKind::Behold {
            action: crate::types::ability::BeholdCostAction::ChooseOrReveal,
        } => None,
    }
}

/// The objects an object-moving cost prompt offers, with the zone each is in now.
#[derive(Clone, Debug)]
pub(crate) struct CostChoices {
    destination: Zone,
    choices: Vec<(ObjectId, Zone)>,
    chosen: Vec<String>,
}

impl CostChoices {
    /// The prompt `state` waits on, answered by `answer`.
    pub(crate) fn at(state: &GameState, answer: &GameAction) -> Option<Self> {
        let WaitingFor::PayCost { kind, choices, .. } = &state.waiting_for else {
            return None;
        };
        let chosen = match answer {
            GameAction::SelectCards { cards } => cards
                .iter()
                .map(|id| state.objects.get(id).map(|o| o.name.clone()))
                .collect::<Option<Vec<_>>>()
                .unwrap_or_default(),
            _ => Vec::new(),
        };
        Some(Self {
            destination: cost_destination(kind)?,
            choices: choices
                .iter()
                .filter_map(|id| state.objects.get(id).map(|o| (*id, o.zone)))
                .collect(),
            chosen,
        })
    }

    /// The move as it stands in `after`: every offered object no longer where it was.
    pub(crate) fn moved(&self, after: &GameState) -> CostMove {
        let mut arrivals: Vec<Option<Zone>> = self
            .choices
            .iter()
            .filter_map(|(id, zone)| {
                let now = after.objects.get(id).map(|o| o.zone);
                (now != Some(*zone)).then_some(now)
            })
            .collect();
        arrivals.sort_unstable();
        CostMove {
            destination: self.destination,
            arrivals,
            chosen: self.chosen.clone(),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum EntryKind {
    Play {
        action: GameAction,
        node: usize,
        locus: PlayLocus,
    },
    /// CR 603.3: a triggered ability resolving.
    Resolution { node: usize },
    Answer {
        action: GameAction,
        optional: AnswerOptionality,
        /// The triggered ability whose resolution asked it (CR 603.5 + CR 608.2d).
        asked_by: Option<usize>,
        /// Set when the answer chose the objects an object-moving cost moves.
        cost_move: Option<CostMove>,
        /// The decision point the answered prompt is, which the every-option proof enumerates.
        point: Option<crate::analysis::decision_template::ChoicePoint>,
        /// CR 603.3b: for a trigger order, the triggers it placed, in the order it placed them.
        ordered: Option<Vec<crate::game::period_confirm::Label>>,
        /// CR 603.3d: for a trigger's target answer, the trigger's source.
        trigger_source: Option<crate::types::identifiers::ObjectId>,
        /// CR 401.2 + CR 608.2d: the source of the resolution that asked this answer, when the
        /// answer named or moved a card that resolution had moved out of a zone hiding it from the
        /// answer's seat.
        hidden_read: Option<crate::types::identifiers::ObjectId>,
        /// CR 701.23a: for an answer at a library search, the owner of the library searched.
        searched_library: Option<PlayerId>,
    },
    /// CR 603.5: an optional answer a stored preference gave, which a replay answers again from
    /// the same store.
    Remembered {
        /// The triggered ability whose resolution asked it.
        asked_by: Option<usize>,
        /// CR 401.2 + CR 608.2d: as `Answer::hidden_read`; a stored answer names no card, so only
        /// a move stamps it.
        hidden_read: Option<crate::types::identifiers::ObjectId>,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct TraceEntry {
    pub seat: PlayerId,
    pub kind: EntryKind,
    /// The stack's size when the entry was made.
    pub depth: usize,
    pub prompt: PromptClass,
    /// The object-id counter when the entry was made, so a replay can tell an object minted
    /// since then from one that existed.
    pub next_object_id: u64,
    pub pile_disclosure: Option<Box<crate::types::events::LibraryPileDisclosure>>,
    /// The entry on top of the stack when the entry was made.
    pub(crate) top: Option<crate::game::period_confirm::TopOfStack>,
    /// CR 601.2g + CR 601.2h: the payments the action made, by hand and automatic ones alike.
    pub(crate) payments: crate::game::period_confirm::Payments,
}

#[cfg(any(test, feature = "test-support"))]
impl TraceEntry {
    /// The public history of a pile answer, with private components projected
    /// using the seats that could see them when it was answered.
    pub fn for_viewer(&self, viewer: Option<PlayerId>) -> Self {
        let mut entry = self.clone();
        if let (Some(disclosure), EntryKind::Answer { action, .. }) =
            (&mut entry.pile_disclosure, &mut entry.kind)
        {
            **disclosure = disclosure.for_viewer(viewer);
            disclosure.project_action(action);
        }
        entry
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NamingCause {
    /// CR 104.4b + CR 733.1b: a node repeated with an optional choice between its occurrences.
    Repeat,
    /// A triggered node is about to resolve again, and its resolution asked an optional answer, or
    /// an optional answer and another node's repeat were made since its previous instance resolved.
    TriggerTop,
    /// A play the period consumed is legal again.
    Restored,
    /// No play was consumed and this one is legal now.
    LegalNow,
    /// CR 104.4b + CR 733.4: a triggered node is about to resolve again with no optional answer
    /// or play since its previous instance resolved.
    MandatoryRecurrence,
}

/// A candidate period: the entries `start..end` of its source as they stood when it was named.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NamedSpan {
    pub start: usize,
    pub end: usize,
    pub cause: NamingCause,
    pub source: SpanSource,
    pub reach: PeriodReach,
}

impl NamedSpan {
    fn in_window(start: usize, end: usize, cause: NamingCause) -> Self {
        Self {
            start,
            end,
            cause,
            source: SpanSource::Window,
            reach: PeriodReach::InStep,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PendingRead {
    node: usize,
    seat: PlayerId,
    locus: PlayLocus,
    /// The play's index in the trace.
    at: usize,
}

/// An action that reverses a play the trace holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Reversal {
    /// CR 734.1: a cancel reverses the entire play in progress.
    Process,
    /// Untapping a manually tapped land reverses the latest mana ability it activated.
    ManaSource(ObjectId),
    /// Withdrawing a mana ability at its payment window reverses that activation alone, in the
    /// shape CR 734.1 gives a reversal: mana abilities activated meanwhile stand. The activation
    /// is named by its source and its `PendingManaAbility::chain_place`.
    ManaAbility(ObjectId, usize),
}

/// The trace as it stood before a play a later action may reverse.
#[derive(Clone, Debug)]
struct UndoPoint {
    undoes: Reversal,
    before: Box<PlayTrace>,
}

impl UndoPoint {
    /// An untap names the land alone, so it undoes whichever of its mana abilities this is.
    fn undone_by(&self, reversal: Reversal) -> bool {
        match (self.undoes, reversal) {
            (Reversal::ManaAbility(source, _), Reversal::ManaSource(untapped)) => {
                source == untapped
            }
            (made, asked) => made == asked,
        }
    }
}

/// A resolution's start as its controller saw it ([`PlayTrace::asking`]).
#[derive(Clone, Debug)]
struct AskingFrame {
    entry: ObjectId,
    seat: PlayerId,
    hidden: im::OrdMap<ObjectId, Zone>,
}

/// What a resolution drew into its seat's view: its source, and the cards hidden from that seat as
/// it began that the seat now sees outside the zone that hid them, each where it is.
#[derive(Clone, Debug)]
struct HiddenRead {
    source: ObjectId,
    seen: Vec<(ObjectId, Option<Zone>)>,
}

impl HiddenRead {
    /// The source, when one of the seen cards is no longer where the read found it.
    fn moved(&self, state: &GameState) -> Option<ObjectId> {
        self.seen
            .iter()
            .any(|(id, zone)| state.objects.get(id).map(|object| object.zone) != *zone)
            .then_some(self.source)
    }
}

/// Where one recorded entry landed: its index in the window's trace, and its index in each live
/// carried span, by that span's seat and key.
#[derive(Clone, Debug)]
struct Recorded {
    at: usize,
    carried: Vec<(PlayerId, NodeKey, usize)>,
}

/// A write into a recorded entry that waits on what the action recording it moves.
#[derive(Clone, Debug)]
enum PendingWrite {
    /// What the answer's asking resolution drew into view.
    HiddenRead(HiddenRead),
    /// What the object-moving cost the answer chose from offered.
    CostMove(CostChoices),
    /// What the action paid.
    Payments,
}

/// A remembered answer held through a priority pass ([`PlayTrace::held`]).
#[derive(Clone, Debug)]
struct HeldAnswer {
    /// The stack entry resolving when it was made.
    during: Option<ObjectId>,
    entry: TraceEntry,
    read: Option<HiddenRead>,
}

/// Every play and answer of one window. `im` collections, so a state copy shares it.
#[derive(Clone, Debug)]
pub(crate) struct PlayTrace {
    window: WindowKey,
    entries: im::Vector<TraceEntry>,
    // ponytail: linear in the step's distinct nodes; bucket by a key hash if a step's node
    // count ever matters.
    nodes: im::Vector<NodeKey>,
    last: im::HashMap<usize, usize>,
    repeated: im::HashSet<usize>,
    last_optional: Option<usize>,
    last_play: Option<usize>,
    optional_triggers: im::HashSet<usize>,
    consumed: im::HashSet<usize>,
    /// Each node's first play, since the node last read legal, that its pending read found
    /// consumed or made from a source that has ceased to exist and was not made again.
    spent_from: im::HashMap<usize, usize>,
    /// Each consumed node named `Restored`, with its first play since: `None` until that play.
    restored: im::HashMap<usize, Option<usize>>,
    pending_reads: im::Vector<PendingRead>,
    named: im::Vector<NamedSpan>,
    /// The first named span no window has read.
    unread: usize,
    marks: WindowMarks,
    undo: im::Vector<UndoPoint>,
    /// CR 734.1: the mana abilities the engine reversed inside the action in progress.
    reversed: Vec<(ObjectId, usize)>,
    /// A reducer-discovered illegal casting procedure, rather than CancelCast.
    process_reversed: bool,
    /// Each entry that activates a mana ability or answers one of its choices (CR 605.3b), with
    /// the ability it belongs to.
    mana_ability_entries: im::HashMap<usize, (ObjectId, usize)>,
    /// Spans carried from earlier windows, in the order their keys last occurred.
    carried: im::Vector<CarriedSpan>,
    /// Carried spans this window named, which a named span's `SpanSource::Carried` indexes.
    carried_named: im::Vector<CarriedSpan>,
    /// Each seat's carrying index, kept across windows.
    carrying: im::HashMap<PlayerId, CarryingIndex>,
    /// The mandatory-recurrence verdict kept for the span starting at this entry, one slot per out
    /// verdict.
    witnessed: [Option<(usize, Witnessed)>; 2],
    /// The every-option proof kept for the mandatory span starting at this entry, one slot per
    /// outcome admission.
    ordered: [Option<(usize, crate::game::period_confirm::OptionProof)>; 2],
    /// While a priority pass resolves the stack: the remembered answers made so far, each with the
    /// stack entry resolving when it was made, held until that entry's resolution is recorded.
    held: Option<Vec<HeldAnswer>>,
    /// The writes the entries recorded in the action in progress wait on, which [`settle`] makes.
    pending: Vec<(Recorded, PendingWrite)>,
    /// CR 401.2: the entry the last recorded priority pass began resolving, its controller, and
    /// the cards hidden from that controller as it began, each in its zone.
    asking: Option<AskingFrame>,
    /// For each resolution entry, the identity of the stack entry directly beneath the one that
    /// resolved; `None` when it resolved alone.
    beneath: im::HashMap<usize, Option<crate::game::period_confirm::TopOfStack>>,
    /// For each resolution entry, the CR 603.3b placement of the stack entry that resolved.
    placed: im::HashMap<usize, Placement>,
}

/// What a rebuild of the window's trace carries instead of re-recording; each index in it counts
/// entries.
#[derive(Clone, Debug, Default)]
struct WindowMarks {
    /// The span the latest offer was made for, with the window's entry count when it was made.
    offered: Option<(NamedSpan, usize)>,
    /// CR 800.4a: the seats living when the trace last looked.
    living: BTreeSet<PlayerId>,
    /// The entry count when the trace last found one of `living` gone.
    departed_at: Option<usize>,
    /// CR 104.4b: how near the loop has come to each crossing its conditions await. A play, an
    /// optional answer or a departure clears it as it is recorded: the loop after it is another
    /// one, whose approach an older and nearer distance would hide.
    awaited: im::Vector<AwaitedRecord>,
}

/// The nearest a window's loop has come to one crossing.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct AwaitedRecord {
    /// The crossing at the smallest `nearest` and the smallest `farthest` any reading gave it.
    crossing: AwaitedCrossing,
    /// The trace's entry count when either last got smaller.
    at: usize,
}

impl WindowMarks {
    fn look(&mut self, living: BTreeSet<PlayerId>, end: usize) {
        if !self.living.is_subset(&living) {
            self.departed_at = Some(end);
            self.awaited.clear();
        }
        self.living = living;
    }

    /// The marks of a trace rebuilt from the entries at `kept_at`.
    fn kept(&self, kept_at: &[usize]) -> Self {
        let Self {
            offered,
            living,
            departed_at,
            awaited,
        } = self;
        let remap = |index: usize| kept_at.iter().filter(|&&at| at < index).count();
        Self {
            // CR 733.2a: a declined window period stays offered until it recurs past the kept
            // entries it was offered over. An offered carried span is not carried: the discard
            // drops every named carried span, so nothing left in the window is the span it named.
            offered: offered
                .filter(|(span, _)| span.source == SpanSource::Window)
                .map(|(span, prefix)| (span, remap(prefix))),
            living: living.clone(),
            departed_at: departed_at.map(remap),
            awaited: awaited
                .iter()
                .map(|record| AwaitedRecord {
                    crossing: record.crossing.clone(),
                    at: remap(record.at),
                })
                .collect(),
        }
    }
}

impl PlayTrace {
    fn new(window: WindowKey) -> Self {
        Self {
            window,
            entries: im::Vector::new(),
            nodes: im::Vector::new(),
            last: im::HashMap::new(),
            repeated: im::HashSet::new(),
            last_optional: None,
            last_play: None,
            optional_triggers: im::HashSet::new(),
            consumed: im::HashSet::new(),
            spent_from: im::HashMap::new(),
            restored: im::HashMap::new(),
            pending_reads: im::Vector::new(),
            named: im::Vector::new(),
            unread: 0,
            marks: WindowMarks::default(),
            undo: im::Vector::new(),
            reversed: Vec::new(),
            process_reversed: false,
            mana_ability_entries: im::HashMap::new(),
            carried: im::Vector::new(),
            carried_named: im::Vector::new(),
            carrying: im::HashMap::new(),
            witnessed: [None, None],
            ordered: [None, None],
            held: None,
            pending: Vec::new(),
            asking: None,
            beneath: im::HashMap::new(),
            placed: im::HashMap::new(),
        }
    }

    /// A new window's trace, which starts with the seats living at its first entry.
    fn for_window(state: &GameState) -> Self {
        let mut trace = Self::new(WindowKey::of(state));
        trace.marks.living = crate::game::period_confirm::seats(state);
        trace
    }

    fn intern(&mut self, key: NodeKey) -> usize {
        if let Some(node) = self.find(&key) {
            return node;
        }
        self.nodes.push_back(key);
        self.nodes.len() - 1
    }

    fn find(&self, key: &NodeKey) -> Option<usize> {
        self.nodes.iter().position(|known| {
            meter!(node_key_compares += 1);
            known == key
        })
    }

    /// Appends an entry that plays or resolves `node`, naming the span back to its previous
    /// occurrence the first time it repeats with an optional choice in between.
    fn push_node_entry(&mut self, node: usize, entry: TraceEntry) {
        let at = self.entries.len();
        meter!(node_map_reads += 1, node_map_writes += 1);
        if let Some(&previous) = self.last.get(&node) {
            if !self.repeated.contains(&node)
                && self
                    .last_optional
                    .is_some_and(|optional| optional >= previous)
            {
                self.repeated.insert(node);
                self.named
                    .push_back(NamedSpan::in_window(previous, at, NamingCause::Repeat));
            }
        }
        self.last.insert(node, at);
        if let EntryKind::Play { locus, .. } = entry.kind {
            // CR 117.1a + CR 117.1b: casting a spell or activating an ability is optional.
            self.last_optional = Some(at);
            self.last_play = Some(at);
            self.marks.awaited.clear();
            if self.restored.get(&node) == Some(&None) {
                self.restored.insert(node, Some(at));
            }
            if locus != PlayLocus::Unread {
                self.pending_reads.push_back(PendingRead {
                    node,
                    seat: entry.seat,
                    locus,
                    at,
                });
            }
        }
        self.entries.push_back(entry);
    }

    /// Appends an entry whose nodes this trace has interned, keeping `prior`, this trace before
    /// anything of the entry was recorded, as where an untap of its mana source returns it.
    fn record(
        &mut self,
        prior: &PlayTrace,
        entry: TraceEntry,
        continues: Option<(ObjectId, usize)>,
    ) -> Recorded {
        let carried = self.carry(&entry, continues);
        let at = self.entries.len();
        self.append(Some(prior), entry, continues);
        Recorded { at, carried }
    }

    /// Appends `entry`, whose nodes are this trace's, to every live carried span, returning where
    /// each copy landed.
    fn carry(
        &mut self,
        entry: &TraceEntry,
        continues: Option<(ObjectId, usize)>,
    ) -> Vec<(PlayerId, NodeKey, usize)> {
        let nodes = &self.nodes;
        self.carried
            .iter_mut()
            .map(|span| {
                meter!(carry_appends += 1);
                let at = span.trace.entries.len();
                let entry = span.trace.reinterned(nodes, entry.clone());
                span.trace.append(None, entry, continues);
                (span.seat, span.key.clone(), at)
            })
            .collect()
    }

    /// Writes into every copy of the entry `recorded` names: the window's and each live carried
    /// span's.
    fn stamp(&mut self, recorded: &Recorded, write: impl Fn(&mut TraceEntry)) {
        let copies = self.carried.iter_mut().filter_map(|span| {
            let &(.., at) = recorded
                .carried
                .iter()
                .find(|(seat, key, _)| *seat == span.seat && *key == span.key)?;
            span.trace.entries.get_mut(at)
        });
        for entry in self.entries.get_mut(recorded.at).into_iter().chain(copies) {
            write(entry);
        }
    }

    /// `entry` with each node of `nodes` it names interned here.
    fn reinterned(&mut self, nodes: &im::Vector<NodeKey>, mut entry: TraceEntry) -> TraceEntry {
        let reintern = |trace: &mut Self, node: usize| {
            let key = match &nodes[node] {
                NodeKey::Unkeyed(_) => NodeKey::Unkeyed(trace.entries.len()),
                key => key.clone(),
            };
            trace.intern(key)
        };
        match &mut entry.kind {
            EntryKind::Play { node, .. } | EntryKind::Resolution { node } => {
                *node = reintern(self, *node);
            }
            EntryKind::Answer { asked_by, .. } | EntryKind::Remembered { asked_by, .. } => {
                *asked_by = asked_by.map(|node| reintern(self, node));
            }
        }
        entry
    }

    /// Appends an entry whose nodes this trace has interned; `prior`, when given, is kept as where
    /// an untap of its mana source returns the trace. `continues` names the mana-ability
    /// activation the entry begins or continues.
    fn append(
        &mut self,
        prior: Option<&PlayTrace>,
        entry: TraceEntry,
        continues: Option<(ObjectId, usize)>,
    ) {
        let mana_play = match entry.kind {
            EntryKind::Play {
                locus: PlayLocus::Mana(..),
                ..
            } => continues,
            _ => None,
        };
        if let Some(ability) = continues {
            self.mana_ability_entries
                .insert(self.entries.len(), ability);
        }
        let undo = mana_play
            .zip(prior)
            .map(|((source, place), prior)| UndoPoint {
                undoes: Reversal::ManaAbility(source, place),
                before: Box::new(prior.clone()),
            });
        match &entry.kind {
            EntryKind::Play { node, .. } | EntryKind::Resolution { node } => {
                self.push_node_entry(*node, entry);
            }
            EntryKind::Answer {
                optional: AnswerOptionality::Optional,
                asked_by,
                ..
            }
            | EntryKind::Remembered { asked_by, .. } => {
                self.last_optional = Some(self.entries.len());
                self.marks.awaited.clear();
                // CR 603.5: a trigger whose resolution asked an optional answer.
                if let Some(node) = asked_by {
                    self.optional_triggers.insert(*node);
                }
                self.entries.push_back(entry);
            }
            EntryKind::Answer {
                optional: AnswerOptionality::Mandatory,
                ..
            } => self.entries.push_back(entry),
        }
        if let Some(undo) = undo {
            self.undo.push_back(undo);
        }
    }

    /// Keeps `before`, this trace before the entry that began the play in progress, as where a
    /// cancel returns it.
    fn begin_play(&mut self, before: Box<PlayTrace>) {
        self.undo.retain(|point| point.undoes != Reversal::Process);
        self.undo.push_back(UndoPoint {
            undoes: Reversal::Process,
            before,
        });
    }

    /// Records the entry at `at` of the trace `from` again, re-interning its nodes here.
    fn rerecord(&mut self, from: &PlayTrace, at: usize, entry: TraceEntry, begins_play: bool) {
        let prior = self.clone();
        let entry = self.reinterned(&from.nodes, entry);
        let to = self.entries.len();
        self.record(&prior, entry, from.mana_ability_entries.get(&at).copied());
        if let Some(beneath) = from.beneath.get(&at) {
            self.beneath.insert(to, beneath.clone());
        }
        if let Some(placed) = from.placed.get(&at) {
            self.placed.insert(to, *placed);
        }
        if begins_play {
            self.begin_play(Box::new(prior));
        }
    }
}

/// Makes every pending write as `state` now stands, into each copy of its entry. The action
/// boundary calls it once the action's own move is complete, before anything in the action reads
/// or copies the entries.
pub(crate) fn settle(state: &mut GameState) {
    let pending = state
        .play_trace
        .as_deref_mut()
        .map(|trace| std::mem::take(&mut trace.pending))
        .unwrap_or_default();
    for (recorded, write) in pending {
        match write {
            // CR 401.2 + CR 608.2d: an answer that moved a card its asking resolution drew acted
            // on it.
            PendingWrite::HiddenRead(read) => {
                let stamp = read.moved(state);
                if let Some(trace) = state.play_trace.as_deref_mut() {
                    trace.stamp(&recorded, |entry| match &mut entry.kind {
                        EntryKind::Answer { hidden_read, .. }
                        | EntryKind::Remembered { hidden_read, .. } => *hidden_read = stamp,
                        EntryKind::Play { .. } | EntryKind::Resolution { .. } => {}
                    });
                }
            }
            PendingWrite::CostMove(choices) => {
                let moved = choices.moved(state);
                if let Some(trace) = state.play_trace.as_deref_mut() {
                    trace.stamp(&recorded, |entry| {
                        if let EntryKind::Answer { cost_move, .. } = &mut entry.kind {
                            *cost_move = Some(moved.clone());
                        }
                    });
                }
            }
            PendingWrite::Payments => {
                let made = crate::game::period_confirm::paid_in_action(state);
                if let Some(trace) = state.play_trace.as_deref_mut() {
                    trace.stamp(&recorded, |entry| entry.payments = made.clone());
                }
            }
        }
    }
}

fn trace_mut(state: &mut GameState) -> &mut PlayTrace {
    roll(state);
    if state.play_trace.is_none() {
        state.play_trace = Some(Box::new(PlayTrace::for_window(state)));
    }
    state.play_trace.as_deref_mut().expect("installed above")
}

/// CR 500.2: the first touch of a new window ends the old one's trace. Each node of the old
/// window whose key its seat's carrying index carries begins a carried span from its last
/// occurrence there (an extra-turn span from the window's start), and a carried span runs on while its reach admits the new window and its key
/// is still carried.
fn roll(state: &mut GameState) {
    let window = WindowKey::of(state);
    let Some(old) = state
        .play_trace
        .take_if(|trace| trace.window != window)
        .map(|trace| *trace)
    else {
        return;
    };
    let mut next = PlayTrace::for_window(state);
    next.carrying = old.carrying.clone();
    let mut seats: Vec<PlayerId> = old
        .last
        .values()
        .map(|&at| old.entries[at].seat)
        .chain(old.carried.iter().map(|span| span.seat))
        .collect();
    seats.sort_unstable();
    seats.dedup();
    for seat in seats {
        refresh_carrying(state, &mut next.carrying, seat);
    }
    let runs = |span: &CarriedSpan, carrying: &im::HashMap<PlayerId, CarryingIndex>| {
        span.reach.survives(span.seat, old.window, window, state)
            && carrying
                .get(&span.seat)
                .and_then(|index| index.reach(&span.key))
                .is_some()
    };
    next.carried = old
        .carried
        .iter()
        .filter(|span| runs(span, &next.carrying))
        .cloned()
        .collect();
    let mut last: Vec<(usize, usize)> = old.last.iter().map(|(&node, &at)| (at, node)).collect();
    last.sort_unstable();
    for (at, node) in last {
        meter!(step_end_lookups += 1);
        let seat = old.entries[at].seat;
        let key = &old.nodes[node];
        let Some(reach) = next.carrying.get(&seat).and_then(|index| index.reach(key)) else {
            continue;
        };
        // CR 500.7: an extra turn repeats every play of its turn, so its span starts at the
        // window's first entry.
        let at = if reach == PeriodReach::ExtraTurn {
            0
        } else {
            at
        };
        let mut trace = PlayTrace::new(old.window);
        for (from, entry) in old.entries.iter().enumerate().skip(at) {
            trace.rerecord(&old, from, entry.clone(), false);
        }
        let span = CarriedSpan {
            key: key.clone(),
            seat,
            reach,
            trace,
        };
        next.carried
            .retain(|carried| carried.seat != seat || carried.key != *key);
        if runs(&span, &next.carrying) {
            next.carried.push_back(span);
        }
    }
    if !next.carried.is_empty() || !next.carrying.is_empty() {
        state.play_trace = Some(Box::new(next));
    }
}

/// Rebuilds `seat`'s carrying index with one Engine B run when the source keys of its objects
/// outside its library changed.
fn refresh_carrying(
    state: &GameState,
    carrying: &mut im::HashMap<PlayerId, CarryingIndex>,
    seat: PlayerId,
) {
    let mut objects: Vec<&GameObject> = Vec::new();
    let mut sources: Vec<AbilitySource<'_>> = Vec::new();
    let mut faces: Vec<SourceKey> = Vec::new();
    for (object, source, key) in object_sources(state.objects.values().filter(|object| {
        meter!(face_set_scans += 1);
        (object.owner == seat || object.controller == seat) && object.zone != Zone::Library
    })) {
        objects.push(object);
        sources.push(source);
        faces.push(key);
    }
    // A key is the image of everything the builder reads, so a change to any of it rebuilds.
    if carrying
        .get(&seat)
        .is_some_and(|index| index.faces == faces)
    {
        return;
    }
    meter!(engine_b_rebuilds += 1);
    let mut keys = Vec::new();
    let mut answered = Vec::new();
    for cycle in candidate_cycles_from_sources(&sources) {
        let Some(reach) = PeriodReach::of_axes(&cycle.unbounded) else {
            continue;
        };
        // A cycle with a play member repeats only with that play.
        if cycle
            .members
            .iter()
            .all(|origin| matches!(origin.slot, AbilitySlot::Trigger(_)))
        {
            answered.extend(
                cycle
                    .members
                    .iter()
                    .filter_map(|origin| origin_key(objects[origin.source], origin.slot)),
            );
        }
        keys.extend(
            cycle
                .members
                .iter()
                .filter_map(|origin| origin_key(objects[origin.source], origin.slot))
                .map(|key| (key, reach)),
        );
    }
    carrying.insert(
        seat,
        CarryingIndex {
            faces,
            keys,
            answered,
        },
    );
}

/// The trace's key for an Engine B node: a spell's cast, an activated ability's definition, or a
/// printed trigger; a replacement or a granted ability keys nothing the trace records.
fn origin_key(object: &GameObject, slot: AbilitySlot) -> Option<NodeKey> {
    match slot {
        AbilitySlot::Ability(index) => {
            let def = object.base_abilities.get(index)?;
            match def.kind {
                AbilityKind::Spell => object.base_printed_ref.clone().map(NodeKey::Cast),
                _ => Some(NodeKey::Activated(Box::new(def.clone()))),
            }
        }
        AbilitySlot::Trigger(index) => {
            printed_trigger_origin(object, index).map(NodeKey::Triggered)
        }
        AbilitySlot::Replacement(_) | AbilitySlot::Granted { .. } => None,
    }
}

/// Whether a play is in progress: the engine withholds priority for it (CR 601.2 + CR 602.2b +
/// CR 704.3), or its maker is choosing how to make it before it is announced.
fn play_in_progress(state: &GameState) -> bool {
    state.withholds_priority() || state.waiting_for.chooses_play_before_announcement()
}

/// A player's play: a spell cast or an ability activated.
enum Play {
    Cast(ObjectId),
    /// CR 707.12: a cast of a copy of the card `source` represents.
    CastCopy(ObjectId),
    Activate(ObjectId, usize),
    Mana(ObjectId, Option<usize>, ManaType),
    Keyword(ObjectId, KeywordActivation),
}

enum Choice {
    Play(Play),
    Answer(Answer),
    Reverse(Reversal),
    /// A preference, a permission, or a shortcut or Resolve All negotiation (CR 733.2a): not a game choice.
    Setting,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Answer {
    /// Passing priority or a concession: never a choice that stops a loop of mandatory actions (CR 104.4b).
    Pass,
    /// Any other answer.
    Take,
}

/// What a submitted action is. Casts and activations are plays (CR 117.1a, CR 117.1b), mana
/// abilities included whether activated at priority or during a payment (CR 605.3a); special
/// actions (CR 116.2) and every other choice are answers.
fn classify(action: &GameAction, prompt: &WaitingFor) -> Choice {
    let at_priority = matches!(prompt, WaitingFor::Priority { .. });
    match action {
        GameAction::CastSpell { object_id, .. }
        | GameAction::CastSpellForFree { object_id, .. }
        | GameAction::CastSpellAsMiracle { object_id, .. }
        | GameAction::CastSpellAsMadness { object_id, .. }
        // CR 702.37c: casting a card face down is a cast.
        | GameAction::PlayFaceDown { object_id, .. } => Choice::Play(Play::Cast(*object_id)),
        GameAction::CastSpellAsSneak { hand_object, .. }
        | GameAction::CastSpellAsWebSlinging { hand_object, .. } => {
            Choice::Play(Play::Cast(*hand_object))
        }
        GameAction::CastPreparedCopy { source } | GameAction::CastParadigmCopy { source } => {
            Choice::Play(Play::CastCopy(*source))
        }
        GameAction::ActivateAbility {
            source_id,
            ability_index,
            ..
        } => Choice::Play(Play::Activate(*source_id, *ability_index)),
        GameAction::TapLandForMana { selection, .. } | GameAction::ActivateManaSource { selection } => {
            Choice::Play(Play::Mana(
                selection.source.object_id,
                selection.ability_index,
                selection.mana_type,
            ))
        }
        GameAction::ActivateNinjutsu {
            ninjutsu_object_id, ..
        } => Choice::Play(Play::Keyword(*ninjutsu_object_id, KeywordActivation::Ninjutsu)),
        // The keyword's own prompt (which creatures, which target) is answered with the same
        // action, so only the one made at priority is the activation.
        GameAction::Equip { equipment_id, .. } if at_priority => {
            Choice::Play(Play::Keyword(*equipment_id, KeywordActivation::Equip))
        }
        GameAction::CrewVehicle { vehicle_id, .. } if at_priority => {
            Choice::Play(Play::Keyword(*vehicle_id, KeywordActivation::Crew))
        }
        GameAction::ActivateStation { spacecraft_id, .. } if at_priority => {
            Choice::Play(Play::Keyword(*spacecraft_id, KeywordActivation::Station))
        }
        GameAction::SaddleMount { mount_id, .. } if at_priority => {
            Choice::Play(Play::Keyword(*mount_id, KeywordActivation::Saddle))
        }
        // At a mana ability's payment window a cancel withdraws the innermost activation alone.
        GameAction::CancelCast => Choice::Reverse(
            prompt
                .suspended_mana_abilities()
                .next()
                .map_or(Reversal::Process, |begun| {
                    Reversal::ManaAbility(begun.source_id, begun.chain_place())
                }),
        ),
        GameAction::UntapLandForMana { object_id } => {
            Choice::Reverse(Reversal::ManaSource(*object_id))
        }
        GameAction::SetAutoPass { .. }
        | GameAction::CancelAutoPass
        | GameAction::SetPhaseStops { .. }
        | GameAction::SetPriorityPassingMode { .. }
        | GameAction::SetPriorityYield { .. }
        | GameAction::SetMayTriggerAutoChoice { .. }
        | GameAction::SetReplacementAutoChoice { .. }
        | GameAction::UnAction { .. }
        | GameAction::SetTriggerOrderTemplate { .. }
        | GameAction::SetLoopRecordingKey { .. }
        | GameAction::Debug(_)
        | GameAction::GrantDebugPermission { .. }
        | GameAction::RevokeDebugPermission { .. }
        // CR 402.3: arranging one's hand has no game significance.
        | GameAction::ReorderHand { .. }
        | GameAction::DeclareShortcut { .. }
        | GameAction::RespondToShortcut { .. }
        | GameAction::DeclineShortcut
        | GameAction::PrecastCopyShortcut { .. }
        | GameAction::BeginResolveAll { .. }
        | GameAction::RespondResolveAllConsent { .. }
        | GameAction::RevokeResolveAllConsent { .. } => Choice::Setting,
        GameAction::Equip { .. }
        | GameAction::CrewVehicle { .. }
        | GameAction::ActivateStation { .. }
        | GameAction::SaddleMount { .. }
        | GameAction::ChooseMeldPair { .. }
        | GameAction::ChooseEntryAttackTarget { .. }
        | GameAction::PlayLand { .. }
        | GameAction::Foretell { .. }
        | GameAction::DeclareAttackers { .. }
        | GameAction::DeclareBlockers { .. }
        | GameAction::ChooseUntap { .. }
        | GameAction::ChooseExert { .. }
        | GameAction::ChooseEnlist { .. }
        | GameAction::ChooseClashOpponent { .. }
        | GameAction::ChooseZoneOpponentChooser { .. }
        | GameAction::ChoosePileOpponent { .. }
        | GameAction::ChooseAnnouncingOpponent { .. }
        | GameAction::ChooseGiftRecipient { .. }
        | GameAction::ChooseAssistPlayer { .. }
        | GameAction::CommitAssistPayment { .. }
        | GameAction::MulliganDecision { .. }
        | GameAction::BackToManaPayment
        | GameAction::SpendPoolMana { .. }
        | GameAction::UnspendPoolMana { .. }
        | GameAction::ArrangeLibraryTop { .. }
        | GameAction::SelectCards { .. }
        | GameAction::ChooseRemoveCounterCostDistribution { .. }
        | GameAction::SelectCoinFlips { .. }
        | GameAction::SelectDieRolls { .. }
        | GameAction::ChooseOutsideGameCards { .. }
        | GameAction::SelectTargets { .. }
        | GameAction::ChooseTarget { .. }
        | GameAction::ChooseReplacement { .. }
        | GameAction::ChooseReplacementAndRemember { .. }
        | GameAction::ChooseEntryController { .. }
        | GameAction::OrderTriggers { .. }
        | GameAction::OrderCostReductions { .. }
        | GameAction::Transform { .. }
        | GameAction::TurnFaceUp { .. }
        | GameAction::SubmitSideboard { .. }
        | GameAction::ChoosePlayDraw { .. }
        | GameAction::ChooseStartingPlayer { .. }
        | GameAction::ChooseDrawStepPlayer { .. }
        | GameAction::ChooseOption { .. }
        | GameAction::SubmitBid { .. }
        | GameAction::SubmitVoteCandidate { .. }
        | GameAction::SubmitSpellbookDraft { .. }
        | GameAction::SubmitPilePartition { .. }
        | GameAction::ChoosePile { .. }
        | GameAction::ChooseBranch { .. }
        | GameAction::SubmitLifeRedistribution { .. }
        | GameAction::ChooseDamageSource { .. }
        | GameAction::SelectModes { .. }
        | GameAction::DecideOptionalCost { .. }
        | GameAction::ChooseAdventureFace { .. }
        | GameAction::ChooseModalFace { .. }
        | GameAction::ChooseAlternativeCast { .. }
        | GameAction::ChooseCastingVariant { .. }
        | GameAction::KeepAllCopyTargets
        | GameAction::ChoosePermanentTypeSlot { .. }
        | GameAction::DecideOptionalEffect { .. }
        | GameAction::ChooseResolutionOptionalPaymentBranch { .. }
        | GameAction::RespondToSpliceOffer { .. }
        | GameAction::DecideOptionalEffectAndRemember { .. }
        | GameAction::PayUnlessCost { .. }
        | GameAction::SayPhrase { .. }
        | GameAction::ChooseUnlessCostBranch { .. }
        | GameAction::ChooseActivationCostBranch { .. }
        | GameAction::PayCombatTax { .. }
        | GameAction::ChooseRingBearer { .. }
        | GameAction::ChoosePair { .. }
        | GameAction::ChooseDungeon { .. }
        | GameAction::ChooseDungeonRoom { .. }
        | GameAction::UnlockRoomDoor { .. }
        | GameAction::RollPlanarDie
        | GameAction::ChooseRoomDoor { .. }
        | GameAction::TapForConvoke { .. }
        | GameAction::HarmonizeTap { .. }
        | GameAction::ChooseSecretAgendaNames { .. }
        | GameAction::DeclareCompanion { .. }
        | GameAction::CompanionToHand
        | GameAction::DiscoverChoice { .. }
        | GameAction::GraveyardPaidCastChoice { .. }
        | GameAction::CascadeChoice { .. }
        | GameAction::RippleChoice { .. }
        | GameAction::FreeCastWindowChoice { .. }
        | GameAction::ChooseTopOrBottom { .. }
        | GameAction::ChooseMutateMergeSide { .. }
        | GameAction::CipherEncode { .. }
        | GameAction::ChooseLegend { .. }
        | GameAction::ChooseBattleProtector { .. }
        | GameAction::AssignCombatDamage { .. }
        | GameAction::AssignBlockerDamage { .. }
        | GameAction::DistributeAmong { .. }
        | GameAction::ChooseCounterMoveDistribution { .. }
        | GameAction::ChooseCountersToRemove { .. }
        | GameAction::SubmitPayAmount { .. }
        | GameAction::RetargetSpell { .. }
        | GameAction::LearnDecision { .. }
        | GameAction::SelectCategoryPermanents { .. }
        | GameAction::ChooseKeptCreatures { .. }
        | GameAction::ChooseKeptPermanents { .. }
        | GameAction::ChooseX { .. }
        | GameAction::SubmitPhyrexianChoices { .. }
        | GameAction::ChooseManaColor { .. }
        | GameAction::PayManaAbilityMana { .. }
        | GameAction::ChooseSpecializeColor { .. }
        | GameAction::PassParadigmOffer
        | GameAction::EndContinuousEffect { .. } => Choice::Answer(Answer::Take),
        GameAction::PassPriority | GameAction::Concede { .. } => Choice::Answer(Answer::Pass),
    }
}

/// Whether an answer was one its chooser could decline — a "may" (CR 603.5), an optional cost
/// (CR 601.2b), "any number" or "up to" — which is a property of the prompt and the answer: at
/// priority, any answer but a pass is an action the player may take instead (CR 116.2, CR 117.1).
fn answer_optionality(prompt: &WaitingFor, answer: Answer) -> AnswerOptionality {
    use AnswerOptionality::{Mandatory, Optional};
    let optional_if = |optional: bool| if optional { Optional } else { Mandatory };
    if answer == Answer::Pass {
        return Mandatory;
    }
    match prompt {
        WaitingFor::Priority { .. } => Optional,
        // CR 603.5 + CR 608.2d: "may" instructions and decline-able offers.
        WaitingFor::AuctionBid { high: Some(_), .. }
        | WaitingFor::OptionalEffectChoice { .. }
        | WaitingFor::OpponentMayChoice { .. }
        | WaitingFor::ResolutionOptionalPaymentChoice { .. }
        | WaitingFor::RepeatDecision { .. }
        | WaitingFor::RevealUntilKeptChoice { .. }
        | WaitingFor::CastOffer { .. }
        | WaitingFor::SpliceOffer { .. }
        | WaitingFor::DefilerPayment { .. }
        | WaitingFor::MiracleReveal { .. }
        | WaitingFor::RippleRevealChoice { .. }
        | WaitingFor::CipherEncodeChoice { .. }
        | WaitingFor::PairChoice { .. }
        | WaitingFor::TributeChoice { .. }
        | WaitingFor::LearnChoice { .. }
        | WaitingFor::SecretAgendaChoice { .. }
        | WaitingFor::CompanionReveal { .. }
        | WaitingFor::CommanderZoneChoice { .. }
        | WaitingFor::HarmonizeTapChoice { .. }
        | WaitingFor::AssistChoosePlayer { .. }
        | WaitingFor::AssistPayment { .. }
        | WaitingFor::ExertChoice { .. }
        | WaitingFor::EnlistChoice { .. }
        | WaitingFor::UntapChoice { .. }
        | WaitingFor::CopyRetarget { .. }
        | WaitingFor::CombatTaxPayment { .. }
        // CR 103.5: a player may take a mulligan.
        | WaitingFor::MulliganDecision { .. }
        // CR 605.3a: a mana ability is never required; declining returns to the payment step.
        | WaitingFor::ManaSourceSelection { .. } => Optional,
        // CR 601.2b + CR 118.9: optional additional and alternative costs.
        WaitingFor::OptionalCostChoice { .. } | WaitingFor::AlternativeCastChoice { .. } => {
            Optional
        }
        // CR 118.12: the player chooses whether to pay an "unless" cost.
        WaitingFor::UnlessPayment { .. } | WaitingFor::UnlessPaymentChooseCost { .. } => Optional,
        // CR 508.1a + CR 509.1a: attackers and blockers are chosen "if any".
        WaitingFor::DeclareAttackers { .. } | WaitingFor::DeclareBlockers { .. } => Optional,
        // CR 107.1c + CR 701.22a + CR 701.25a + CR 701.34a + CR 701.56a: "any number".
        WaitingFor::ScryChoice { .. }
        | WaitingFor::SurveilChoice { .. }
        | WaitingFor::ProliferateChoice { .. }
        | WaitingFor::TimeTravelChoice { .. }
        | WaitingFor::MoveCountersDistribution { .. }
        | WaitingFor::ChooseUntapSubset { .. }
        | WaitingFor::RedistributeLifeTotals { .. }
        | WaitingFor::KeepWithinTotalPowerChoice { .. }
        // A removal distribution can elect zero even when it cannot decline.
        | WaitingFor::RemoveCountersChoice { .. } => Optional,
        // CR 115.7d: choosing new targets may leave every target unchanged.
        WaitingFor::RetargetChoice { scope, .. } => optional_if(*scope == RetargetScope::All),
        WaitingFor::ReplacementChoice { kind, .. } => {
            optional_if(*kind == ReplacementChoiceKind::OptionalBranch)
        }
        WaitingFor::TargetSelection { target_slots, .. }
        | WaitingFor::TriggerTargetSelection { target_slots, .. } => {
            optional_if(target_slots.iter().any(|slot| slot.optional))
        }
        WaitingFor::ModeChoice { modal, .. } | WaitingFor::AbilityModeChoice { modal, .. } => {
            optional_if(modal.min_choices == 0)
        }
        WaitingFor::MultiTargetSelection { min_targets, .. } => optional_if(*min_targets == 0),
        WaitingFor::ChooseObjectsSelection { min, .. }
        | WaitingFor::EachPlayerCopyChosenSelection { min, .. } => optional_if(*min == 0),
        WaitingFor::PayAmountChoice { min, .. } => optional_if(*min == 0),
        WaitingFor::PayCost { min_count, .. }
        | WaitingFor::DrawnThisTurnTopdeckChoice { min_count, .. } => optional_if(*min_count == 0),
        // CR 608.2c + CR 608.2d: an exact pick follows its instruction whatever `min_count`
        // holds; only a zero-floored up-to range can be declined.
        WaitingFor::EffectZoneChoice {
            up_to, min_count, ..
        } => optional_if(*up_to && *min_count == 0),
        WaitingFor::DigChoice {
            up_to, keep_count, ..
        } => optional_if(*up_to || *keep_count == 0),
        // CR 701.23b: a search of a hidden zone for a stated quality need not find. A search for
        // several described cards need not either, in a graveyard too (see
        // `selection_matches_each_filter`).
        WaitingFor::SearchChoice {
            up_to,
            allows_partial_find,
            constraint,
            ..
        } => optional_if(*up_to || *allows_partial_find || constraint.permits_partial_find()),
        WaitingFor::OutsideGameChoice { up_to, .. }
        | WaitingFor::ChooseFromZoneChoice { up_to, .. } => optional_if(*up_to),
        // A floored "discard one or more" prompt cannot be
        // declined to zero, so it is mandatory like an exact prompt.
        WaitingFor::DiscardChoice {
            up_to, min_count, ..
        } => optional_if(*up_to && *min_count == 0),
        // A floored hero-event prompt (Krang's minimum) cannot be declined
        // to zero, so it is mandatory like an exact prompt.
        WaitingFor::HeroEventChoice { up_to, min, .. } => {
            optional_if(*up_to && *min == 0)
        }
        // CR 107.1c: "any number" always admits the empty selection.
        WaitingFor::RevealChoice {
            optional,
            cardinality,
            ..
        } => optional_if(*optional || *cardinality == ObjectSelectionCardinality::AnyNumber),
        // CR 733.2a + CR 104.4b: the shortcut and Resolve All negotiations are not instructions.
        WaitingFor::ResolveAllConsent { .. }
        | WaitingFor::ResolveAllReady { .. }
        | WaitingFor::LoopShortcut { .. }
        | WaitingFor::RespondToShortcut { .. }
        | WaitingFor::PrecastCopyShortcutOffer { .. }
        | WaitingFor::RespondToPrecastCopyShortcut { .. } => Mandatory,
        // CR 701.44d: the next permanent to explore is chosen, never declined.
        WaitingFor::ExploreChoice { .. }
        // CR 701.30c: each clashing player puts their card on top or on the bottom.
        | WaitingFor::ClashCardPlacement { .. }
        | WaitingFor::PhysicalContest { .. }
        | WaitingFor::MeldPairChoice { .. }
        | WaitingFor::MeldAttackTargetChoice { .. }
        | WaitingFor::EntryAttackTargetChoice { .. }
        | WaitingFor::EntryBlockingAttackerChoice { .. }
        | WaitingFor::OpeningHandBottomCards { .. }
        | WaitingFor::ManaPayment { .. }
        | WaitingFor::ChooseXValue { .. }
        | WaitingFor::GameOver { .. }
        | WaitingFor::EntryControllerChoice { .. }
        | WaitingFor::OrderTriggers { .. }
        | WaitingFor::MemberOrderChoice { .. }
        | WaitingFor::CopyTargetChoice { .. }
        | WaitingFor::ReturnAsAuraTarget { .. }
        | WaitingFor::EquipTarget { .. }
        | WaitingFor::CrewVehicle { .. }
        | WaitingFor::StationTarget { .. }
        | WaitingFor::SaddleMount { .. }
        | WaitingFor::RippleBottomOrder { .. }
        | WaitingFor::RevealUntilBottomOrder { .. }
        | WaitingFor::DigBottomOrder { .. }
        | WaitingFor::LibraryTopArrangement { .. }
        | WaitingFor::ArrangePlanarDeckTopChoice { .. }
        | WaitingFor::CoinFlipKeepChoice { .. }
        | WaitingFor::DieKeepChoice { .. }
        | WaitingFor::DigRestSplitChoice { .. }
        | WaitingFor::SearchPartitionChoice { .. }
        | WaitingFor::BeholdChoice { .. }
        | WaitingFor::EmpowerJaceChoice { .. }
        | WaitingFor::ChooseOneOfBranch { .. }
        | WaitingFor::ConniveDiscard { .. }
        | WaitingFor::ManifestDreadChoice { .. }
        | WaitingFor::BetweenGamesSideboard { .. }
        | WaitingFor::BetweenGamesChoosePlayDraw { .. }
        | WaitingFor::ChooseStartingPlayer { .. }
        | WaitingFor::ChooseDrawStepOrder { .. }
        | WaitingFor::NamedChoice { .. }
        | WaitingFor::OpponentGuess { .. }
        | WaitingFor::SpellbookDraft { .. }
        | WaitingFor::DamageSourceChoice { .. }
        | WaitingFor::DiscardToHandSize { .. }
        | WaitingFor::ChooseGiftRecipient { .. }
        | WaitingFor::OrderCostReductions { .. }
        | WaitingFor::ModalFaceChoice { .. }
        | WaitingFor::MutateMergeChoice { .. }
        | WaitingFor::CastingVariantChoice { .. }
        | WaitingFor::ChoosePermanentTypeSlot { .. }
        | WaitingFor::WardDiscardChoice { .. }
        | WaitingFor::WardSacrificeChoice { .. }
        | WaitingFor::UnlessBounceChoice { .. }
        | WaitingFor::UnlessBlightChoice { .. }
        | WaitingFor::ChooseRingBearer { .. }
        | WaitingFor::ChooseRoomDoor { .. }
        | WaitingFor::ChooseDungeon { .. }
        | WaitingFor::ChooseDungeonRoom { .. }
        | WaitingFor::SpecializeColor { .. }
        | WaitingFor::ActivationCostOneOfChoice { .. }
        | WaitingFor::CostTypeChoice { .. }
        | WaitingFor::BlightChoice { .. }
        | WaitingFor::PayManaAbilityMana { .. }
        | WaitingFor::ManaAbilityManaPayment { .. }
        | WaitingFor::ChooseManaColor { .. }
        | WaitingFor::CollectEvidenceChoice { .. }
        | WaitingFor::TopOrBottomChoice { .. }
        | WaitingFor::PopulateChoice { .. }
        | WaitingFor::ClashChooseOpponent { .. }
        | WaitingFor::ChooseFromZoneOpponentChooser { .. }
        | WaitingFor::ChooseAnnouncingOpponent { .. }
        | WaitingFor::AuctionBid { high: None, .. }
        | WaitingFor::VoteChoice { .. }
        | WaitingFor::SeparatePilesChooseOpponent { .. }
        | WaitingFor::SeparatePilesPartition { .. }
        | WaitingFor::SeparatePilesChoice { .. }
        | WaitingFor::ChooseLegend { .. }
        | WaitingFor::ReplacementDecisionOrder { .. }
        | WaitingFor::BattleProtectorChoice { .. }
        | WaitingFor::CategoryChoice { .. }
        | WaitingFor::KeepExactPermanentsChoice { .. }
        | WaitingFor::AssignCombatDamage { .. }
        | WaitingFor::AssignBlockerDamage { .. }
        | WaitingFor::DistributeAmong { .. }
        | WaitingFor::PhyrexianPayment { .. }
        // Digital-only Alchemy (no CR entry): the "one of them" token-host
        // choice names no "may" — the controller picks one of the stamped
        // entrants, or no prompt is raised at all.
        | WaitingFor::ChooseTokenHost { .. } => Mandatory,
    }
}

/// CR 104.4b: the loop decision `action` answers at `prompt`; `None` for a play, a pass, a
/// setting, or a prompt with a single forced option (CR 733.4).
pub(crate) fn answered_choice(
    action: &GameAction,
    prompt: &WaitingFor,
) -> Option<AnswerOptionality> {
    match classify(action, prompt) {
        Choice::Answer(Answer::Take) if !prompt.is_forced_one_option_choice() => {
            Some(answer_optionality(prompt, Answer::Take))
        }
        Choice::Answer(Answer::Take | Answer::Pass)
        | Choice::Play(_)
        | Choice::Reverse(_)
        | Choice::Setting => None,
    }
}

/// The node and legality locus of a play, read from the state before the play is made.
fn play_node(state: &GameState, play: &Play, at: usize) -> (NodeKey, PlayLocus) {
    let printed = |id: ObjectId| state.objects.get(&id).and_then(|o| o.printed_ref.clone());
    let activated = |id: ObjectId, index: usize| {
        state
            .objects
            .get(&id)
            .and_then(|o| o.abilities.get(index))
            .map(|def| {
                let locus = if crate::game::mana_abilities::is_mana_ability(def) {
                    PlayLocus::Mana(id, Some(index))
                } else {
                    PlayLocus::Activate(id, index)
                };
                (NodeKey::Activated(Box::new(def.clone())), locus)
            })
            .unwrap_or((NodeKey::Unkeyed(at), PlayLocus::Unread))
    };
    match *play {
        Play::Cast(id) => (
            printed(id).map_or(NodeKey::Unkeyed(at), NodeKey::Cast),
            PlayLocus::Cast(id),
        ),
        Play::CastCopy(source) => (
            printed(source).map_or(NodeKey::Unkeyed(at), NodeKey::Cast),
            PlayLocus::Unread,
        ),
        Play::Activate(id, index) | Play::Mana(id, Some(index), _) => activated(id, index),
        Play::Mana(id, None, mana_type) => {
            (NodeKey::IntrinsicMana(mana_type), PlayLocus::Mana(id, None))
        }
        Play::Keyword(id, kind) => (
            printed(id).map_or(NodeKey::Unkeyed(at), |printed| NodeKey::KeywordActivated {
                printed,
                kind,
            }),
            PlayLocus::Unread,
        ),
    }
}

/// The node of a triggered stack entry; `None` when the entry is not a triggered ability.
fn trigger_node(state: &GameState, entry: &StackEntry, at: usize) -> Option<NodeKey> {
    let StackEntryKind::TriggeredAbility { ability, .. } = &entry.kind else {
        return None;
    };
    if let Some(origin) = &ability.delayed_origin {
        return Some(NodeKey::Delayed(origin.clone()));
    }
    let Some(definition_ref) = &ability.trigger_definition_ref else {
        return Some(NodeKey::Unkeyed(at));
    };
    let origin = match &definition_ref.occurrence {
        TriggerDefinitionOccurrenceRef::Printed { printed_index, .. } => state
            .objects
            .get(&definition_ref.source.object_id)
            .and_then(|source| printed_trigger_origin(source, *printed_index)),
        TriggerDefinitionOccurrenceRef::CopiedValue { printed_origin, .. } => {
            printed_origin.clone()
        }
        TriggerDefinitionOccurrenceRef::KeywordCompanion { .. }
        | TriggerDefinitionOccurrenceRef::CopyRetained { .. }
        | TriggerDefinitionOccurrenceRef::Granted { .. }
        | TriggerDefinitionOccurrenceRef::ExpandedGrant { .. }
        | TriggerDefinitionOccurrenceRef::Unmaterialized => None,
    };
    Some(origin.map_or_else(
        || NodeKey::TriggeredOccurrence(definition_ref.clone()),
        NodeKey::Triggered,
    ))
}

/// The triggered ability whose resolution is asking a choice (CR 603.5 + CR 608.2d).
fn asking_node(state: &GameState, at: usize) -> Option<NodeKey> {
    state
        .resolving_stack_entry
        .as_ref()
        .and_then(|entry| trigger_node(state, entry, at))
}

/// The pre-action trace, restored when the action does not apply, and the reversal the action
/// makes when it does.
pub(crate) struct TraceSnapshot {
    before: Option<Box<PlayTrace>>,
    reverses: Option<Reversal>,
    /// The trace before the action's entry, when no play was in progress before it.
    opening: Option<Box<PlayTrace>>,
}

/// Records a player's game choice at the outermost action boundary, before it runs.
pub(crate) fn begin_action(
    state: &mut GameState,
    seat: PlayerId,
    action: &GameAction,
) -> Option<TraceSnapshot> {
    if !state.records_loops() {
        state.play_trace = None;
        return None;
    }
    if !recording(state) {
        return None;
    }
    let choice = classify(action, &state.waiting_for);
    if matches!(choice, Choice::Setting) {
        return None;
    }
    metered(|| {
        let before = state.play_trace.clone();
        meter!(actions_recorded += 1);
        crate::game::perf_counters::record_play_trace_action();
        // Every snapshot a reversal restores is this trace before the entry touches any field.
        let prior = trace_mut(state).clone();
        let at = prior.entries.len();
        let depth = state.stack.len();
        let top = state
            .stack
            .back()
            .map(crate::game::period_confirm::entry_identity);
        let prompt = if matches!(state.waiting_for, WaitingFor::Priority { .. }) {
            PromptClass::Priority
        } else {
            PromptClass::Other
        };
        let next_object_id = state.next_object_id;
        let mut cost = None;
        let mut read = None;
        let (entry, continues) = match choice {
            Choice::Reverse(reversal) => {
                return Some(TraceSnapshot {
                    before,
                    reverses: Some(reversal),
                    opening: None,
                });
            }
            Choice::Play(play) => {
                let (key, locus) = play_node(state, &play, at);
                let node = trace_mut(state).intern(key);
                let entry = TraceEntry {
                    seat,
                    kind: EntryKind::Play {
                        action: action.clone(),
                        node,
                        locus,
                    },
                    depth,
                    prompt,
                    next_object_id,
                    pile_disclosure: None,
                    top,
                    payments: Default::default(),
                };
                // It will stand above every activation suspended at the prompt it begins at.
                let begins = match locus {
                    PlayLocus::Mana(source, _) => {
                        Some((source, state.waiting_for.suspended_mana_abilities().count()))
                    }
                    PlayLocus::Cast(_) | PlayLocus::Activate(..) | PlayLocus::Unread => None,
                };
                (entry, begins)
            }
            Choice::Answer(answer) => {
                let optional = answer_optionality(&state.waiting_for, answer);
                let point = state.waiting_for.option_point();
                let trigger_source = match &state.waiting_for {
                    WaitingFor::TriggerTargetSelection { source_id, .. } => *source_id,
                    _ => None,
                };
                let ordered = match action {
                    GameAction::OrderTriggers { order } => {
                        crate::game::period_confirm::ordered_labels(state, order)
                    }
                    _ => None,
                };
                let asking = asking_node(state, at);
                let searched_library = match &state.waiting_for {
                    WaitingFor::SearchChoice {
                        player,
                        library_owner,
                        ..
                    } => Some(library_owner.unwrap_or(*player)),
                    _ => None,
                };
                // CR 608.2d: an answer that names a drawn card acted on it; any other waits for
                // what the action moves.
                let drawn = drawn_into_view(state, seat);
                let named = action.related_object_ids();
                let names_drawn = drawn
                    .as_ref()
                    .is_some_and(|read| read.seen.iter().any(|(id, _)| named.contains(id)));
                let hidden_read = drawn
                    .as_ref()
                    .filter(|_| names_drawn)
                    .map(|read| read.source);
                read = drawn.filter(|_| !names_drawn);
                let pile_disclosure =
                    super::effects::separate_piles::private_library::submitted_disclosure(
                        state, action,
                    )
                    .map(Box::new);
                cost = CostChoices::at(state, action);
                let trace = trace_mut(state);
                let asked_by = asking.map(|key| trace.intern(key));
                let entry = TraceEntry {
                    seat,
                    kind: EntryKind::Answer {
                        action: action.clone(),
                        optional,
                        asked_by,
                        cost_move: None,
                        point,
                        ordered,
                        trigger_source,
                        hidden_read,
                        searched_library,
                    },
                    depth,
                    prompt,
                    next_object_id,
                    pile_disclosure,
                    top,
                    payments: Default::default(),
                };
                let continues = state
                    .waiting_for
                    .continued_mana_ability()
                    .map(|pending| (pending.source_id, pending.chain_place()));
                (entry, continues)
            }
            Choice::Setting => return None,
        };
        let opening = (!play_in_progress(state)).then(|| Box::new(prior.clone()));
        let trace = trace_mut(state);
        let recorded = trace.record(&prior, entry, continues);
        trace.pending.extend(
            (read.map(PendingWrite::HiddenRead).into_iter())
                .chain(cost.map(PendingWrite::CostMove))
                .chain([PendingWrite::Payments])
                .map(|write| (recorded.clone(), write)),
        );
        Some(TraceSnapshot {
            before,
            reverses: None,
            opening,
        })
    })
}

/// CR 734.1: the engine reversed this mana ability's activation inside the action in progress.
pub(crate) fn mana_ability_reversed(state: &mut GameState, source: ObjectId, place: usize) {
    if let Some(trace) = state.play_trace.as_deref_mut() {
        trace.reversed.push((source, place));
    }
}

/// CR 734.1: the cast rollback also reversed mana activations made during it.
/// Use the trace's exact undo identities, including nested choices.
pub(crate) fn cast_mana_abilities_reversed(state: &mut GameState) {
    if let Some(trace) = state.play_trace.as_deref_mut() {
        let abilities: Vec<_> = trace
            .undo
            .iter()
            .rev()
            .take_while(|point| point.undoes != Reversal::Process)
            .filter_map(|point| match point.undoes {
                Reversal::ManaAbility(source, place) => Some((source, place)),
                Reversal::Process | Reversal::ManaSource(_) => None,
            })
            .collect();
        trace.reversed.extend(abilities);
    }
}

/// CR 734.1: a failed casting procedure reverses the same play as CancelCast.
pub(crate) fn casting_procedure_reversed(state: &mut GameState) {
    if let Some(trace) = state.play_trace.as_deref_mut() {
        trace.process_reversed = true;
    }
}

/// Restores the trace when the action did not apply; applies the reversal when it did.
pub(crate) fn end_action(
    state: &mut GameState,
    snapshot: Option<TraceSnapshot>,
    disposition: Option<ActionDisposition>,
) {
    let Some(snapshot) = snapshot else {
        return;
    };
    match disposition {
        None => {
            state.play_trace = snapshot.before;
            return;
        }
        // CR 734.1: an action that can't be legally completed is reversed entire, as a cancel is.
        Some(ActionDisposition::Reversed) => {
            state.play_trace = snapshot.before;
            reverse(state, Reversal::Process);
            return;
        }
        Some(ActionDisposition::Applied) => {}
    }
    // Taken before the action's own reversal installs a trace restored from an undo point.
    let reversed = state
        .play_trace
        .as_deref_mut()
        .map(|trace| std::mem::take(&mut trace.reversed))
        .unwrap_or_default();
    let process_reversed = state
        .play_trace
        .as_deref_mut()
        .is_some_and(|trace| std::mem::take(&mut trace.process_reversed));
    if let Some(reversal) = snapshot.reverses {
        reverse(state, reversal);
    } else if process_reversed {
        reverse(state, Reversal::Process);
    }
    let began_play = play_in_progress(state);
    for (source, place) in reversed {
        reverse(state, Reversal::ManaAbility(source, place));
    }
    let tapped = &state.lands_tapped_for_mana;
    if let Some(trace) = state.play_trace.as_deref_mut() {
        // A play begins at the action after which one is in progress, whatever prompt that
        // action answered; the engine's state, not the prompt, says which action that was.
        if let Some(before) = snapshot.opening.filter(|_| began_play) {
            trace.begin_play(before);
        }
        // A mana ability stays reversible while the engine still tracks its land's tap, or while
        // a play is in progress whose payment window a cancel may yet withdraw it from.
        trace.undo.retain(|point| match point.undoes {
            Reversal::Process => true,
            // An untap's request; no point is kept under it.
            Reversal::ManaSource(_) => false,
            Reversal::ManaAbility(source, _) => {
                began_play || tapped.values().any(|ids| ids.contains(&source))
            }
        });
    }
}

/// Restores the trace to its state before the reversed play and records again what came after it
/// that the reversal leaves standing; a cancel leaves only the mana abilities activated while
/// making the play and their choices, which the engine does not reverse (CR 734.1), and a
/// withdrawn mana ability leaves everything but its own answers.
fn reverse(state: &mut GameState, reversal: Reversal) {
    let Some(trace) = state.play_trace.as_deref() else {
        return;
    };
    let Some(point) = trace
        .undo
        .iter()
        .rev()
        .find(|point| point.undone_by(reversal))
    else {
        return;
    };
    let process_at = trace
        .undo
        .iter()
        .find(|point| point.undoes == Reversal::Process)
        .map(|point| point.before.entries.len());
    let reversed_at = point.before.entries.len();
    let mut restored = (*point.before).clone();
    for (at, entry) in trace.entries.iter().enumerate().skip(reversed_at + 1) {
        let ability = trace.mana_ability_entries.get(&at);
        let dropped = match reversal {
            Reversal::Process => ability.is_none(),
            // The reversed activation's own answers, wherever they sit.
            Reversal::ManaAbility(source, place) => ability == Some(&(source, place)),
            Reversal::ManaSource(_) => false,
        };
        if dropped {
            continue;
        }
        restored.rerecord(trace, at, entry.clone(), Some(at) == process_at);
    }
    state.play_trace = Some(Box::new(restored));
}

/// CR 603.3b: the batch of triggered abilities put on the stack since a player last received
/// priority.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Placement(u64);

/// CR 603.3b: which triggered stack entries were put on the stack in one batch.
#[derive(Clone, Debug, Default)]
pub(crate) struct TriggerPlacements {
    priorities: u64,
    placed: im::HashMap<ObjectId, Placement>,
}

impl TriggerPlacements {
    /// CR 603.3b: a player received priority, so later triggers go on the stack in a new batch.
    pub(crate) fn priority_received(&mut self) {
        self.priorities += 1;
    }

    /// CR 603.3b: stamps `entry` with the current batch.
    pub(crate) fn place(&mut self, entry: ObjectId) {
        self.placed.insert(entry, Placement(self.priorities));
    }

    /// Drops the record of `entry`, which left the stack.
    pub(crate) fn forget(&mut self, entry: ObjectId) {
        self.placed.remove(&entry);
    }

    /// Drops every record, for a stack emptied at once.
    pub(crate) fn forget_all(&mut self) {
        self.placed.clear();
    }

    /// CR 603.3b: the batch `entry` was put on the stack in, when it was recorded.
    pub(crate) fn of(&self, entry: ObjectId) -> Option<Placement> {
        self.placed.get(&entry).copied()
    }
}

/// The stack, object-id counter and trigger placements as they stood before a priority pass
/// resolved its top.
pub(crate) struct BeforeResolution {
    stack: im::Vector<StackEntry>,
    next_object_id: u64,
    placements: TriggerPlacements,
}

/// The stack as it stood before a priority pass resolves its top, when the trace records it or a
/// replayed cycle logs its resolutions; from here until the pass's resolutions are recorded,
/// remembered answers are held.
pub(crate) fn stack_before_resolution(state: &mut GameState) -> Option<BeforeResolution> {
    if in_simulation_probe()
        && state.loop_detection.samples()
        && state
            .stack
            .back()
            .is_some_and(|e| matches!(e.kind, StackEntryKind::TriggeredAbility { .. }))
    {
        meter!(resolution_hooks_in_probe += 1);
    }
    let recording = recording(state);
    if !recording && !crate::game::period_confirm::cycle_resolutions_held() {
        return None;
    }
    if recording {
        let asking = state.stack.back().map(|top| AskingFrame {
            entry: top.id,
            seat: top.controller,
            hidden: crate::game::visibility::hidden_from(state, top.controller)
                .into_iter()
                .filter_map(|id| state.objects.get(&id).map(|object| (id, object.zone)))
                .collect(),
        });
        let trace = trace_mut(state);
        trace.held = Some(Vec::new());
        trace.asking = asking;
    }
    Some(BeforeResolution {
        stack: state.stack.clone(),
        next_object_id: state.next_object_id,
        placements: state.trigger_placements.clone(),
    })
}

/// CR 401.2 + CR 608.2d: what the resolving entry drew into `seat`'s view, when it is the entry the
/// asking frame began and `seat` its controller.
fn drawn_into_view(state: &GameState, seat: PlayerId) -> Option<HiddenRead> {
    let resolving = state.resolving_stack_entry.as_ref()?;
    let frame = state.play_trace.as_ref()?.asking.as_ref()?;
    if frame.seat != seat || resolving.id != frame.entry {
        return None;
    }
    let hidden: BTreeSet<ObjectId> = frame.hidden.keys().copied().collect();
    let seen = crate::game::visibility::shown(state, seat, &hidden)
        .into_iter()
        .map(|id| (id, state.objects.get(&id).map(|object| object.zone)))
        // CR 701.23a: a search's pick is still in the zone the search shows; a drawn card has
        // left it.
        .filter(|(id, zone)| *zone != frame.hidden.get(id).copied())
        .collect();
    Some(HiddenRead {
        source: resolving.source_id,
        seen,
    })
}

/// CR 603.5: records an optional answer `seat`'s stored preference gave. During a priority pass
/// it is held, since the resolution that asked it is recorded only after the pass.
pub(crate) fn note_remembered(state: &mut GameState, seat: PlayerId) {
    if !recording(state) {
        return;
    }
    let at = trace_mut(state).entries.len();
    let asking = asking_node(state, at);
    let during = state.resolving_stack_entry.as_ref().map(|entry| entry.id);
    let depth = state.stack.len();
    let next_object_id = state.next_object_id;
    let read = drawn_into_view(state, seat);
    let trace = trace_mut(state);
    let asked_by = asking.map(|key| trace.intern(key));
    let entry = TraceEntry {
        seat,
        kind: EntryKind::Remembered {
            asked_by,
            hidden_read: None,
        },
        depth,
        prompt: PromptClass::Other,
        next_object_id,
        pile_disclosure: None,
        top: None,
        payments: Default::default(),
    };
    if let Some(held) = trace.held.as_mut() {
        held.push(HeldAnswer {
            during,
            entry,
            read,
        });
        return;
    }
    let prior = trace.clone();
    let recorded = trace.record(&prior, entry, None);
    trace
        .pending
        .extend(read.map(|read| (recorded, PendingWrite::HiddenRead(read))));
}

/// Records, in order, the held remembered answers made while `during` resolved, or every one
/// left when `during` is `None`.
fn record_held(state: &mut GameState, held: &mut Vec<HeldAnswer>, during: Option<ObjectId>) {
    let (now, later): (Vec<_>, Vec<_>) = std::mem::take(held)
        .into_iter()
        .partition(|answer| during.is_none() || answer.during == during);
    *held = later;
    for HeldAnswer {
        mut entry, read, ..
    } in now
    {
        // CR 401.2 + CR 608.2d: the pass bounds the asking resolution, so what it moved is known.
        if let (EntryKind::Remembered { hidden_read, .. }, Some(read)) = (&mut entry.kind, &read) {
            *hidden_read = read.moved(state);
        }
        let trace = trace_mut(state);
        let prior = trace.clone();
        trace.record(&prior, entry, None);
    }
}

/// CR 603.3: records each triggered ability among the `consumed` entries that resolved from
/// the top of `before`, each followed by the remembered answers its resolution made, and logs
/// every one to a replayed cycle's resolutions. Triggered mana abilities never use the stack
/// (CR 605.4a).
pub(crate) fn record_resolutions(state: &mut GameState, before: &BeforeResolution, consumed: u32) {
    let consumed = usize::try_from(consumed).unwrap_or(usize::MAX);
    if crate::game::period_confirm::cycle_resolutions_held() {
        for entry in before.stack.iter().rev().take(consumed) {
            crate::game::period_confirm::note_cycle_resolution(
                crate::game::period_confirm::entry_identity(entry),
                before.placements.of(entry.id),
            );
        }
    }
    if !recording(state) {
        return;
    }
    metered(|| {
        let mut held = trace_mut(state).held.take().unwrap_or_default();
        for (resolved, entry) in before.stack.iter().rev().take(consumed).enumerate() {
            let at = trace_mut(state).entries.len();
            if let Some(key) = trigger_node(state, entry, at) {
                meter!(resolutions_recorded += 1);
                let trace = trace_mut(state);
                let prior = trace.clone();
                let node = trace.intern(key);
                trace.record(
                    &prior,
                    TraceEntry {
                        seat: entry.controller,
                        kind: EntryKind::Resolution { node },
                        depth: before.stack.len() - resolved,
                        prompt: PromptClass::Priority,
                        next_object_id: before.next_object_id,
                        pile_disclosure: None,
                        top: None,
                        payments: Default::default(),
                    },
                    None,
                );
                trace
                    .beneath
                    .insert(at, beneath_identity(&before.stack, resolved));
                if let Some(placed) = before.placements.of(entry.id) {
                    trace.placed.insert(at, placed);
                }
            }
            record_held(state, &mut held, Some(entry.id));
        }
        record_held(state, &mut held, None);
    });
}

/// The identity of the entry directly beneath the one `resolved` places from the top of `stack`.
fn beneath_identity(
    stack: &im::Vector<StackEntry>,
    resolved: usize,
) -> Option<crate::game::period_confirm::TopOfStack> {
    stack
        .iter()
        .rev()
        .nth(resolved + 1)
        .map(crate::game::period_confirm::entry_identity)
}

/// Whether `locus` names a mana ability's source that no longer exists.
fn source_ceased(state: &GameState, locus: PlayLocus) -> bool {
    matches!(locus, PlayLocus::Mana(id, Some(_)) if !state.objects.contains_key(&id))
}

/// CR 111.7 + CR 111.1: where the play at `at` is made now that its token source has ceased to
/// exist, in a span starting at `from`. The plays of one activated mana ability from `from` on
/// whose sources ceased take, one each and in order, the battlefield objects made since the first
/// of them that their seat controls and that bear the ability.
fn remade_source(
    state: &GameState,
    trace: &PlayTrace,
    from: usize,
    at: usize,
) -> Option<PlayLocus> {
    let entry = trace.entries.get(at)?;
    let EntryKind::Play { node, locus, .. } = entry.kind else {
        return None;
    };
    let PlayLocus::Mana(_, Some(index)) = locus else {
        return None;
    };
    if !source_ceased(state, locus) {
        return None;
    }
    let NodeKey::Activated(definition) = trace.nodes.get(node)? else {
        return None;
    };
    let earlier: Vec<&TraceEntry> = trace
        .entries
        .iter()
        .skip(from)
        .take(at.saturating_sub(from))
        .filter(|play| {
            play.seat == entry.seat
                && matches!(
                    play.kind,
                    EntryKind::Play { node: other, locus: PlayLocus::Mana(source, Some(i)), .. }
                        if other == node && i == index && !state.objects.contains_key(&source)
                )
        })
        .collect();
    let since = earlier
        .first()
        .map_or(entry.next_object_id, |first| first.next_object_id);
    let mut remade: Vec<ObjectId> = state
        .battlefield
        .iter()
        .copied()
        .filter(|id| id.0 >= since)
        .filter(|id| {
            state.objects.get(id).is_some_and(|object| {
                object.controller == entry.seat
                    && object.abilities.get(index) == Some(&**definition)
            })
        })
        .collect();
    remade.sort_unstable();
    remade
        .get(earlier.len())
        .map(|&id| PlayLocus::Mana(id, Some(index)))
}

/// The object [`remade_source`] finds for the entry at `at` of a span the current window named
/// in its own trace; a carried span has none.
pub(crate) fn remade_play_source(
    state: &GameState,
    span: NamedSpan,
    at: usize,
) -> Option<ObjectId> {
    let remade = match span.source {
        SpanSource::Window => remade_source(state, current(state)?, span.start, at),
        SpanSource::Carried(_) => None,
    };
    match remade? {
        PlayLocus::Mana(id, _) => Some(id),
        PlayLocus::Cast(_) | PlayLocus::Activate(..) | PlayLocus::Unread => None,
    }
}

/// One legality read of one play through the engine's own authority (mana abilities by CR
/// 605.3a's); `None` when the locus has no single-play authority.
fn read_legality(state: &GameState, holder: PlayerId, locus: &PlayLocus) -> Option<bool> {
    #[cfg(feature = "test-support")]
    let copies_before = crate::game::perf_counters::take_cost_snapshot().state_copies;
    let legal = match *locus {
        PlayLocus::Cast(id) => crate::game::casting::can_cast_object_now(state, holder, id),
        PlayLocus::Activate(id, index) => {
            crate::game::casting::can_activate_ability_now(state, holder, id, index)
        }
        PlayLocus::Mana(id, Some(index)) => {
            let def = state.objects.get(&id)?.abilities.get(index)?;
            crate::game::mana_abilities::can_activate_mana_ability_now(
                state, holder, id, index, def,
            )
        }
        PlayLocus::Mana(_, None) | PlayLocus::Unread => return None,
    };
    meter!(
        legality_reads += 1,
        legality_read_copies +=
            crate::game::perf_counters::take_cost_snapshot().state_copies - copies_before,
    );
    Some(legal)
}

/// CR 104.4b + CR 733.4: how the span back to the start of the recurring triggered `node`'s
/// period, ending at a frame with `stack`, is named — `TriggerTop` when its resolution asked an
/// optional answer, or an optional answer and another node's repeat were made since with no play;
/// `MandatoryRecurrence` when neither a play nor an optional answer was made since; otherwise not
/// at all.
fn trigger_top_cause(
    trace: &PlayTrace,
    node: usize,
    stack: &im::Vector<StackEntry>,
) -> Option<(usize, NamingCause)> {
    if trace.optional_triggers.contains(&node) {
        return period_start(trace, node, stack, None)
            .map(|start| (start, NamingCause::TriggerTop));
    }
    let start = period_start(trace, node, stack, trace.last_play)?;
    let recurs_inside = || {
        trace
            .repeated
            .iter()
            .any(|repeated| trace.last.get(repeated).is_some_and(|&at| at > start))
    };
    if trace.last_optional.is_some_and(|optional| optional > start) && recurs_inside() {
        return Some((start, NamingCause::TriggerTop));
    }
    let answered = trace
        .last_optional
        .is_some_and(|optional| optional >= start);
    (!answered).then_some((start, NamingCause::MandatoryRecurrence))
}

/// CR 603.3b: two instances of one trigger put on the stack together, as recorded at placement.
pub(crate) fn batched_sibling(placed: Option<Placement>, preceding: Option<Placement>) -> bool {
    placed.is_some() && placed == preceding
}

/// CR 104.4b + CR 733.2a: a period's frame, by its depth and the entry directly beneath its top.
#[derive(Clone, Debug)]
pub(crate) struct FrameBase {
    depth: usize,
    beneath: Option<crate::game::period_confirm::TopOfStack>,
}

impl FrameBase {
    pub(crate) fn of(stack: &im::Vector<StackEntry>) -> Self {
        Self {
            depth: stack.len(),
            beneath: beneath_identity(stack, 0),
        }
    }

    /// Whether the frame's top node resolving at `depth` over `beneath`, placed as `placed`, is
    /// the frame again rather than a point inside its period (CR 603.2: a printed trigger can
    /// resolve more than once a period); at another depth the frame may hold accumulation
    /// beneath, which the replay's end admits, but a batched sibling of its preceding resolution
    /// is no new point.
    fn admits(
        &self,
        depth: usize,
        beneath: Option<&Option<crate::game::period_confirm::TopOfStack>>,
        placed: Option<Placement>,
        preceding: Option<Placement>,
    ) -> bool {
        if depth == self.depth {
            return beneath == Some(&self.beneath);
        }
        !batched_sibling(placed, preceding)
    }

    /// Whether the stack is at the same depth with a matching signature for the entry immediately
    /// below the top. The caller checks the top signature separately.
    pub(crate) fn recurs_at(&self, stack: &im::Vector<StackEntry>) -> bool {
        let at = Self::of(stack);
        at.depth == self.depth && at.beneath == self.beneath
    }
}

/// The latest resolution of the triggered `node` after `floor` that starts the period ending at a
/// frame with `node` on top of `stack`; none deeper than the frame unless a seat has left since.
fn period_start(
    trace: &PlayTrace,
    node: usize,
    stack: &im::Vector<StackEntry>,
    floor: Option<usize>,
) -> Option<usize> {
    let frame = FrameBase::of(stack);
    let resolves_node = |at: usize| matches!(trace.entries[at].kind, EntryKind::Resolution { node: resolved } if resolved == node);
    let preceding = |at: usize| {
        (0..at)
            .rev()
            .find(|&before| resolves_node(before))
            .and_then(|before| trace.placed.get(&before).copied())
    };
    // CR 104.4b + CR 733.2a: a period runs from a frame back to that frame.
    (0..=*trace.last.get(&node)?)
        .rev()
        .take_while(|&at| floor.is_none_or(|floor| at > floor))
        .find(|&at| {
            resolves_node(at)
                && frame.admits(
                    trace.entries[at].depth,
                    trace.beneath.get(&at),
                    trace.placed.get(&at).copied(),
                    preceding(at),
                )
        })
        // CR 405.5: no span starts deeper than the frame; a recurring trigger cannot resolve
        // deeper at every one of its frames around a cycle, so it is named where its last
        // resolution is not deeper.
        .filter(|&at| {
            trace.entries[at].depth <= frame.depth
                // CR 800.4a: a start before a seat left keeps its name, since that seat's entries
                // left the stack with it (`FrameEnd::gone_beneath`).
                || trace.marks.departed_at.is_some_and(|left| at < left)
        })
}

/// CR 104.4b + CR 733.2a: what a mandatory-recurrence span was read as.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Witnessed {
    Declared,
    /// Offered, with the counted take, the board residual the replay that read it minted, the
    /// period its take performs, the count the offer names, one repetition's signature and the
    /// objects that repetition names; the residual is empty when that replay kept a random outcome.
    Offered {
        counted_take: crate::analysis::loop_check::CountedTake,
        residual: crate::analysis::resource::BoardDelta,
        period: Box<crate::game::period_confirm::ConfirmedPeriod>,
        count: crate::analysis::decision_template::IterationCount,
        signature: Option<Box<crate::analysis::resource::PeriodSignature>>,
        objects: crate::analysis::resource::PeriodObjects,
    },
    Refused,
    /// CR 704.5a + CR 733.2a: a loss period the mandatory pass cannot crown, which its holder may
    /// shortcut.
    Breakable,
}

fn out_slot(out: PriorityOut) -> usize {
    match out {
        PriorityOut::Absent => 0,
        PriorityOut::Held => 1,
    }
}

/// The verdict kept for the mandatory-recurrence span of the current window starting at `start`,
/// computed under `out`.
pub(crate) fn witnessed(state: &GameState, start: usize, out: PriorityOut) -> Option<Witnessed> {
    current(state)?.witnessed[out_slot(out)]
        .as_ref()
        .filter(|(at, _)| *at == start)
        .map(|(_, verdict)| verdict.clone())
}

/// Keeps `verdict` for the mandatory-recurrence span of the current window starting at `start`,
/// computed under `out`.
pub(crate) fn note_witnessed(
    state: &mut GameState,
    start: usize,
    out: PriorityOut,
    verdict: Witnessed,
) {
    let window = WindowKey::of(state);
    if let Some(trace) = state
        .play_trace
        .as_deref_mut()
        .filter(|trace| trace.window == window)
    {
        trace.witnessed[out_slot(out)] = Some((start, verdict));
    }
}

fn outcomes_slot(outcomes: crate::game::period_confirm::Outcomes) -> usize {
    use crate::game::period_confirm::Outcomes;
    match outcomes {
        Outcomes::Refused => 0,
        Outcomes::Admitted => 1,
    }
}

/// The every-option proof kept for the mandatory span of the current window starting at `start`,
/// computed under `outcomes`.
pub(crate) fn order_proof(
    state: &GameState,
    start: usize,
    outcomes: crate::game::period_confirm::Outcomes,
) -> Option<crate::game::period_confirm::OptionProof> {
    current(state)?.ordered[outcomes_slot(outcomes)]
        .filter(|&(at, _)| at == start)
        .map(|(_, proof)| proof)
}

/// Keeps `proof` for the mandatory span of the current window starting at `start`, computed
/// under `outcomes`.
pub(crate) fn note_order_proof(
    state: &mut GameState,
    start: usize,
    outcomes: crate::game::period_confirm::Outcomes,
    proof: crate::game::period_confirm::OptionProof,
) {
    let window = WindowKey::of(state);
    if let Some(trace) = state
        .play_trace
        .as_deref_mut()
        .filter(|trace| trace.window == window)
    {
        trace.ordered[outcomes_slot(outcomes)] = Some((start, proof));
    }
}

/// CR 104.4b: the current window's records once a reading found the loop on its way to `crossings`,
/// and whether any of those is still being approached: it got nearer, by its nearest or its
/// farthest frame, since the loop last resolved `cycle` triggered abilities, one cycle's. Both
/// distances only shrink, so a loop that never ends stalls after finitely many readings.
pub(crate) fn awaited(
    state: &GameState,
    crossings: Vec<AwaitedCrossing>,
    cycle: usize,
) -> (im::Vector<AwaitedRecord>, Approach) {
    let Some(trace) = current(state) else {
        return (im::Vector::new(), Approach::Stalled);
    };
    let now = trace.entries.len();
    let mut records = trace.marks.awaited.clone();
    let mut approach = Approach::Stalled;
    for crossing in crossings {
        let known = records
            .iter_mut()
            .find(|record| record.crossing.same_crossing(&crossing));
        let at = match known {
            Some(record) => {
                let held = &mut record.crossing;
                if crossing.nearest < held.nearest || crossing.farthest < held.farthest {
                    held.nearest = held.nearest.min(crossing.nearest);
                    held.farthest = held.farthest.min(crossing.farthest);
                    record.at = now;
                }
                record.at
            }
            None => {
                records.push_back(AwaitedRecord { crossing, at: now });
                now
            }
        };
        let resolved = trace
            .entries
            .iter()
            .skip(at)
            .filter(|entry| matches!(entry.kind, EntryKind::Resolution { .. }))
            .count();
        if resolved < cycle {
            approach = Approach::Nearing;
        }
    }
    (records, approach)
}

/// Keeps `records` for the current window.
pub(crate) fn note_awaited(state: &mut GameState, records: im::Vector<AwaitedRecord>) {
    let window = WindowKey::of(state);
    if let Some(trace) = state
        .play_trace
        .as_deref_mut()
        .filter(|trace| trace.window == window)
    {
        trace.marks.awaited = records;
    }
}

/// The window's naming, at the base's priority window: a play the period made is named once it
/// is available again (CR 733.1b, CR 733.2a), before it is repeated. Returns every span named
/// since the window before, repeats first, in the order they were named.
pub(crate) fn name_window(state: &mut GameState) -> Vec<NamedSpan> {
    if !recording(state) {
        return Vec::new();
    }
    let WaitingFor::Priority { player: holder } = state.waiting_for else {
        return Vec::new();
    };
    // CR 733.2a: another seat's open window records the holder's plays only so they replay;
    // they are named for the holder only inside its own.
    if !state.records_loops_for(holder) {
        return Vec::new();
    }
    roll(state);
    let Some(mut trace) = state.play_trace.as_deref().cloned() else {
        return Vec::new();
    };
    metered(|| {
        meter!(windows += 1);
        // CR 117.3c: the priority a player receives right after a play shows whether the play
        // consumed what it needs to be made again.
        let mut kept = im::Vector::new();
        for read in trace.pending_reads.iter() {
            if read.seat != holder {
                kept.push_back(*read);
                continue;
            }
            match read_legality(state, holder, &read.locus) {
                Some(true) => {
                    trace.consumed.remove(&read.node);
                    trace.spent_from.remove(&read.node);
                }
                Some(false) => {
                    trace.consumed.insert(read.node);
                    trace.spent_from.entry(read.node).or_insert(read.at);
                }
                // A token spent and not made again is not a consumed play, which would turn the
                // empty-stack retry to consumed plays only; it only starts its node's span.
                None => {
                    if source_ceased(state, read.locus)
                        && remade_source(state, &trace, read.at, read.at).is_none()
                    {
                        trace.spent_from.entry(read.node).or_insert(read.at);
                    }
                }
            }
        }
        trace.pending_reads = kept;
        let end = trace.entries.len();
        trace
            .marks
            .look(crate::game::period_confirm::seats(state), end);
        if let Some(top) = state.stack.back() {
            // A play is named only with the stack empty; a trigger is named as its next instance
            // comes to the top, so the span closes a recurrence the trace has already seen.
            let node = trigger_node(state, top, end).and_then(|key| trace.find(&key));
            if let Some(node) = node {
                meter!(node_map_reads += 1);
                if let Some((start, cause)) = trigger_top_cause(&trace, node, &state.stack) {
                    trace
                        .named
                        .push_back(NamedSpan::in_window(start, end, cause));
                }
            }
        } else {
            let mut played: Vec<(usize, usize, PlayLocus)> = trace
                .last
                .iter()
                .filter_map(|(&node, &at)| match trace.entries.get(at) {
                    Some(TraceEntry {
                        seat,
                        kind: EntryKind::Play { locus, .. },
                        ..
                    }) if *seat == holder => Some((at, node, *locus)),
                    _ => None,
                })
                .collect();
            // The retry order: each qualifying node in the order it was last made.
            played.sort_unstable_by_key(|(at, ..)| *at);
            let any_consumed = played
                .iter()
                .any(|(_, node, _)| trace.consumed.contains(node));
            let cause = if any_consumed {
                NamingCause::Restored
            } else {
                NamingCause::LegalNow
            };
            let mut earlier_starts = Vec::new();
            for (start, node, locus) in played {
                // CR 111.7 + CR 111.1: a token source spent and made again is a consumed play
                // that is available again, so its node is retried at the token made again.
                let remade = remade_source(state, &trace, start, start);
                if any_consumed && !trace.consumed.contains(&node) && remade.is_none() {
                    continue;
                }
                if let Some(&first) = trace.spent_from.get(&node).filter(|&&first| first < start) {
                    earlier_starts.push((first, node));
                }
                if read_legality(state, holder, &remade.unwrap_or(locus)) == Some(true) {
                    trace.spent_from.remove(&node);
                    if cause == NamingCause::Restored && trace.consumed.contains(&node) {
                        // CR 733.1b: the period a restoration closes runs from the node's first
                        // play since the restoration before, and is asked ahead of its tail.
                        if let Some(&Some(first)) = trace.restored.get(&node) {
                            if first < start {
                                trace
                                    .named
                                    .push_back(NamedSpan::in_window(first, end, cause));
                            }
                        }
                        trace.restored.insert(node, None);
                    }
                    trace
                        .named
                        .push_back(NamedSpan::in_window(start, end, cause));
                }
            }
            // A token node played more than once before it was available again is also named
            // from the first of those plays, after every span the window names from a last play.
            for (first, node) in earlier_starts {
                let Some(locus) = remade_source(state, &trace, first, first) else {
                    continue;
                };
                if read_legality(state, holder, &locus) == Some(true) {
                    trace.spent_from.remove(&node);
                    trace
                        .named
                        .push_back(NamedSpan::in_window(first, end, cause));
                }
            }
        }
        name_carried(state, holder, &mut trace);
    });
    let unread = trace.named.iter().skip(trace.unread).copied().collect();
    trace.unread = trace.named.len();
    state.play_trace = Some(Box::new(trace));
    unread
}

/// Names `holder`'s carried spans, in the order their keys last occurred, once each comes round:
/// with a trigger on top, when it is the carried trigger and its resolution asked an optional
/// answer in the span, or its cycle is all triggers and the span holds an optional answer and no
/// play; with an empty stack, when the carried play is legal now. Nothing is asked
/// while a play of the span is on the stack. A named carried span ends.
fn name_carried(state: &GameState, holder: PlayerId, trace: &mut PlayTrace) {
    let mut kept = im::Vector::new();
    for span in std::mem::take(&mut trace.carried) {
        let cause = (span.seat == holder && !play_on_stack(state, &span.trace))
            .then(|| carried_cause(state, holder, &span, &trace.carrying))
            .flatten();
        let Some(cause) = cause else {
            kept.push_back(span);
            continue;
        };
        trace.named.push_back(NamedSpan {
            start: 0,
            end: span.trace.entries.len(),
            cause,
            source: SpanSource::Carried(trace.carried_named.len()),
            reach: span.reach,
        });
        trace.carried_named.push_back(span);
    }
    trace.carried = kept;
}

fn carried_cause(
    state: &GameState,
    holder: PlayerId,
    span: &CarriedSpan,
    carrying: &im::HashMap<PlayerId, CarryingIndex>,
) -> Option<NamingCause> {
    let node = span.trace.find(&span.key)?;
    // CR 733.1b + CR 733.2a: a carried trigger's period holding an optional answer and no play is
    // one its player may shortcut; its key's return in a later window is the recurrence.
    let answered_only = || {
        span.trace.last_optional.is_some()
            && span.trace.last_play.is_none()
            && carrying
                .get(&span.seat)
                .is_some_and(|index| index.answered.contains(&span.key))
    };
    match state.stack.back() {
        Some(top) => (trigger_node(state, top, 0).as_ref() == Some(&span.key)
            && (span.trace.optional_triggers.contains(&node) || answered_only()))
        .then_some(NamingCause::TriggerTop),
        None => {
            // CR 500.7 + CR 733.2a: an extra-turn period comes round in the step it began in.
            if span.reach == PeriodReach::ExtraTurn
                && WindowKey::of(state).phase() != span.trace.window.phase()
            {
                return None;
            }
            let &at = span.trace.last.get(&node)?;
            let EntryKind::Play { locus, .. } = span.trace.entries.get(at)?.kind else {
                return None;
            };
            (read_legality(state, holder, &locus) == Some(true)).then_some(NamingCause::LegalNow)
        }
    }
}

/// Whether a spell or ability a play of `trace` made is on the stack.
fn play_on_stack(state: &GameState, trace: &PlayTrace) -> bool {
    let sources: Vec<ObjectId> = trace
        .entries
        .iter()
        .filter_map(|entry| match entry.kind {
            EntryKind::Play {
                locus: PlayLocus::Cast(id) | PlayLocus::Activate(id, _),
                ..
            } => Some(id),
            _ => None,
        })
        .collect();
    state.stack.iter().any(|entry| {
        matches!(
            entry.kind,
            StackEntryKind::Spell { .. } | StackEntryKind::ActivatedAbility { .. }
        ) && sources.contains(&entry.source_id)
    })
}

/// Notes the span an offer was made for.
pub(crate) fn note_offered(state: &mut GameState, span: NamedSpan) {
    let window = WindowKey::of(state);
    if let Some(trace) = state
        .play_trace
        .as_deref_mut()
        .filter(|trace| trace.window == window)
    {
        trace.marks.offered = Some((span, trace.entries.len()));
    }
}

/// CR 733.2a: whether `span` names a period this window already offered: a window span ending
/// within the trace as it stood at the offer, or the offered carried span itself. A refused
/// declaration leaves the plays standing, so this is what keeps the window from offering it again.
pub(crate) fn offer_latched(state: &GameState, span: NamedSpan) -> bool {
    current(state)
        .and_then(|trace| trace.marks.offered)
        .is_some_and(|(offered, prefix)| match span.source {
            SpanSource::Window => span.end <= prefix,
            SpanSource::Carried(_) => span == offered,
        })
}

/// The printed identity of the node a triggered stack entry resolves, as a replayed cycle reports
/// what it performed; the source's name when the node has none.
pub(crate) fn resolution_identity(state: &GameState, entry: &StackEntry) -> Option<String> {
    let StackEntryKind::TriggeredAbility { source_name, .. } = &entry.kind else {
        return None;
    };
    Some(match trigger_node(state, entry, 0)? {
        NodeKey::Triggered(origin) => origin.printed_ref.face_name,
        NodeKey::Delayed(origin) => origin.creator.face_name,
        NodeKey::Cast(_)
        | NodeKey::Activated(_)
        | NodeKey::IntrinsicMana(_)
        | NodeKey::KeywordActivated { .. }
        | NodeKey::TriggeredOccurrence(_)
        | NodeKey::Unkeyed(_) => source_name.clone(),
    })
}

/// The current window's trace; `None` when none was recorded or it belongs to an ended step.
fn current(state: &GameState) -> Option<&PlayTrace> {
    state
        .play_trace
        .as_deref()
        .filter(|trace| trace.window == WindowKey::of(state))
}

/// CR 733.2a: drops `holder`'s plays and resolutions from the window's trace, each with the answers
/// made after it, since a period is evidence about the seat that made it and only the holder's own
/// is theirs to discard.
pub(crate) fn discard_seat(state: &mut GameState, holder: PlayerId) {
    let Some(trace) = current(state) else {
        state.play_trace = None;
        return;
    };
    let mut kept = PlayTrace::new(trace.window);
    kept.carrying = trace.carrying.clone();
    // CR 734.1: another seat's play in progress keeps the point its cancel returns to.
    let process_at = play_in_progress(state)
        .then(|| {
            trace
                .undo
                .iter()
                .find(|point| point.undoes == Reversal::Process)
                .map(|point| point.before.entries.len())
        })
        .flatten();
    let mut owner = None;
    let mut kept_at = Vec::new();
    for (at, entry) in trace.entries.iter().enumerate() {
        if matches!(
            entry.kind,
            EntryKind::Play { .. } | EntryKind::Resolution { .. }
        ) {
            owner = Some(entry.seat);
        }
        if owner.unwrap_or(entry.seat) != holder {
            kept.rerecord(trace, at, entry.clone(), Some(at) == process_at);
            kept_at.push(at);
        }
    }
    kept.marks = trace.marks.kept(&kept_at);
    kept.carried = trace
        .carried
        .iter()
        .filter(|span| span.seat != holder)
        .cloned()
        .collect();
    // CR 733.2a: the records outlive the entries, so a loop its holder declines is still found to
    // have stalled.
    state.play_trace =
        (!kept.entries.is_empty() || !kept.carried.is_empty() || !kept.marks.awaited.is_empty())
            .then(|| Box::new(kept));
}

/// CR 733.2a: a seat's evidence never spans a change of its loop-recording key, so no period
/// splices plays made before a press onto plays made after it.
pub(crate) fn key_edge(state: &mut GameState, seat: PlayerId) {
    roll(state);
    discard_seat(state, seat);
}

/// The current window's entries.
pub(crate) fn current_entries(state: &GameState) -> Option<&im::Vector<TraceEntry>> {
    current(state).map(|trace| &trace.entries)
}

/// The entries a span the current window named reads.
pub(crate) fn span_entries(state: &GameState, span: NamedSpan) -> Option<&im::Vector<TraceEntry>> {
    let trace = current(state)?;
    match span.source {
        SpanSource::Window => Some(&trace.entries),
        SpanSource::Carried(index) => trace
            .carried_named
            .get(index)
            .map(|span| &span.trace.entries),
    }
}

/// Installs a trace of `plays` for the current window, each a priority play at depth 0.
#[cfg(any(test, feature = "test-support"))]
pub fn install_plays_for_tests(state: &mut GameState, plays: &[(PlayerId, PlayLocus)]) {
    let mut trace = PlayTrace::new(WindowKey::of(state));
    for &(seat, locus) in plays {
        let node = trace.intern(NodeKey::Unkeyed(trace.entries.len()));
        let action = match locus {
            PlayLocus::Activate(source_id, ability_index)
            | PlayLocus::Mana(source_id, Some(ability_index)) => GameAction::ActivateAbility {
                source_id,
                ability_index,
                payment_mode: Default::default(),
            },
            PlayLocus::Cast(object_id) => GameAction::CastSpell {
                object_id,
                card_id: state
                    .objects
                    .get(&object_id)
                    .map_or(crate::types::identifiers::CardId(0), |object| {
                        object.card_id
                    }),
                targets: Vec::new(),
                payment_mode: Default::default(),
            },
            PlayLocus::Mana(_, None) | PlayLocus::Unread => GameAction::PassPriority,
        };
        trace.entries.push_back(TraceEntry {
            seat,
            kind: EntryKind::Play {
                action,
                node,
                locus,
            },
            depth: 0,
            prompt: PromptClass::Priority,
            next_object_id: state.next_object_id,
            pile_disclosure: None,
            top: None,
            payments: Default::default(),
        });
    }
    state.play_trace = Some(Box::new(trace));
}

/// Every span the current window's trace names, in the order it named them.
#[cfg(any(test, feature = "test-support"))]
pub(crate) fn current_named(state: &GameState) -> Vec<NamedSpan> {
    current(state).map_or_else(Vec::new, |trace| trace.named.iter().copied().collect())
}

/// Runs a hook, metering the whole-state copies it makes outside its legality reads.
#[cfg(feature = "test-support")]
fn metered<R>(hook: impl FnOnce() -> R) -> R {
    use crate::game::perf_counters::{play_trace_counters, take_cost_snapshot};
    let copies = take_cost_snapshot().state_copies;
    let read_copies = play_trace_counters().legality_read_copies;
    let result = hook();
    let read_copies = play_trace_counters().legality_read_copies - read_copies;
    meter!(trace_state_copies += take_cost_snapshot().state_copies - copies - read_copies);
    result
}

#[cfg(not(feature = "test-support"))]
fn metered<R>(hook: impl FnOnce() -> R) -> R {
    hook()
}

/// The trace as a test reads it: every entry and every named span, in order.
#[cfg(any(test, feature = "test-support"))]
#[derive(Clone, Debug)]
pub struct PlayTraceView {
    pub entries: Vec<TraceEntry>,
    pub named: Vec<NamedSpan>,
    pub node_count: usize,
    pub offered: Option<NamedSpan>,
    /// The live carried spans, in order.
    pub carried: Vec<CarriedView>,
    /// Each seat's carrying index: the source keys its last Engine B run read, by seat.
    pub carrying: Vec<(PlayerId, Vec<SourceKey>)>,
}

/// A live carried span as a test reads it: its seat, reach, entry count, and its key's face.
#[cfg(any(test, feature = "test-support"))]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CarriedView {
    pub seat: PlayerId,
    pub reach: PeriodReach,
    pub entries: usize,
    /// The printed face of a cast or a trigger key; `None` for any other key.
    pub face: Option<String>,
}

/// The current window's trace; `None` when none was recorded or it belongs to an ended step.
#[cfg(any(test, feature = "test-support"))]
pub fn play_trace_view(state: &GameState) -> Option<PlayTraceView> {
    let trace = current(state)?;
    Some(PlayTraceView {
        entries: trace.entries.iter().cloned().collect(),
        named: trace.named.iter().copied().collect(),
        node_count: trace.nodes.len(),
        offered: trace.marks.offered.map(|(span, _)| span),
        carried: trace
            .carried
            .iter()
            .map(|span| CarriedView {
                seat: span.seat,
                reach: span.reach,
                entries: span.trace.entries.len(),
                face: match &span.key {
                    NodeKey::Cast(printed) => Some(printed.face_name.clone()),
                    NodeKey::Triggered(origin) => Some(origin.printed_ref.face_name.clone()),
                    _ => None,
                },
            })
            .collect(),
        carrying: {
            let mut carrying: Vec<_> = (trace.carrying.iter())
                .map(|(seat, index)| (*seat, index.faces.clone()))
                .collect();
            carrying.sort_by_key(|(seat, _)| *seat);
            carrying
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::ability::{Effect, ResolvedAbility, TargetFilter};
    use crate::types::counter::CounterType;
    use crate::types::game_state::{MulliganDecisionEntry, MulliganDecisionPhase};
    use crate::types::identifiers::CardId;

    fn effect(source: ObjectId) -> Box<ResolvedAbility> {
        Box::new(ResolvedAbility::new(
            Effect::Explore,
            vec![],
            source,
            PlayerId(0),
        ))
    }

    /// CR 701.9b: a two-card `DiscardChoice` (the discarding player chooses),
    /// "up to" with floor `min_count` or exact.
    fn discard_choice(up_to: bool, min_count: usize) -> WaitingFor {
        WaitingFor::DiscardChoice {
            player: PlayerId(0),
            count: 2,
            cards: vec![ObjectId(1), ObjectId(2)],
            source_id: ObjectId(1),
            effect_kind: crate::types::ability::EffectKind::Discard,
            up_to,
            min_count,
            unless_filter: None,
            discard_frame: None,
            occurrence_owner: None,
            noun: Some(crate::types::game_state::DiscardNoun::Unrestricted),
        }
    }

    /// A one-card `SearchChoice` whose graveyard match rules out `allows_partial_find`.
    fn search_choice(constraint: crate::types::ability::SearchSelectionConstraint) -> WaitingFor {
        WaitingFor::SearchChoice {
            player: PlayerId(0),
            library_owner: Some(PlayerId(0)),
            cards: vec![ObjectId(1)],
            count: 1,
            reveal: false,
            up_to: false,
            allows_partial_find: false,
            constraint,
            ordering_hint: Default::default(),
            split: None,
        }
    }

    /// A three-card graveyard-to-hand `EffectZoneChoice`, exact or "up to" with floor `min_count`.
    fn effect_zone_choice(count: usize, min_count: usize, up_to: bool) -> WaitingFor {
        WaitingFor::EffectZoneChoice {
            player: PlayerId(0),
            cards: vec![ObjectId(1), ObjectId(2), ObjectId(3)],
            prior_choices: Default::default(),
            count,
            min_count,
            up_to,
            source_id: ObjectId(1),
            effect_kind: crate::types::ability::EffectKind::ChangeZone,
            zone: Zone::Graveyard,
            destination: Some(Zone::Hand),
            enter_tapped: crate::types::zones::EtbTapState::Unspecified,
            enter_transformed: false,
            enters_under_player: None,
            enters_attacking: false,
            owner_library: false,
            track_exiled_by_source: false,
            face_down_in_exile: crate::types::ability::ExileConcealment::Public,
            face_down_profile: None,
            with_entry_effect: None,
            enter_with_counters: vec![],
            conditional_enter_with_counters: vec![],
            count_param: 0,
            library_position: None,
            library_shuffle: crate::types::ability::LibraryShuffleMode::PerObject,
            mass_library_order: None,
            is_cost_payment: false,
            enters_modified_if: None,
            duration: None,
            performed_by: None,
            privacy_zones: None,
            entry_withheld: None,
        }
    }

    fn retarget(scope: RetargetScope) -> WaitingFor {
        WaitingFor::RetargetChoice {
            player: PlayerId(0),
            stack_entry_index: 0,
            stack_entry_id: None,
            scope,
            current_targets: vec![],
            slots: vec![],
            slot_pools: vec![],
            keep_is_distinct: Vec::new(),
            legal_new_targets: vec![],
        }
    }

    /// The crossing `comparator` awaits as its margin moves from `first` to `second`, on P1's
    /// `source`: P1's life against 20, as Transcendence reads it ("When you have 20 or more life,
    /// you lose the game.").
    fn awaited_crossing(
        source: u64,
        comparator: crate::types::ability::Comparator,
        first: i64,
        second: i64,
    ) -> Option<AwaitedCrossing> {
        use crate::game::ability_scan::{ComparatorRead, ConditionComparator, ReadScope};
        use crate::types::ability::{PlayerScope, QuantityExpr, QuantityRef};
        let condition = crate::analysis::resource::FunctioningComparator {
            source: ObjectId(source),
            controller: PlayerId(1),
            scoped: None,
            read: ComparatorRead::Stated(ConditionComparator {
                lhs: QuantityExpr::Ref {
                    qty: QuantityRef::LifeTotal {
                        player: PlayerScope::Controller,
                    },
                },
                comparator,
                rhs: QuantityExpr::Fixed { value: 20 },
                scope: ReadScope::Source,
            }),
        };
        AwaitedCrossing::between(&condition, first, second)
    }

    /// The record of a loop one short of Transcendence's threshold, last nearer at `at`.
    fn awaited_record(at: usize) -> AwaitedRecord {
        let crossing = awaited_crossing(1, crate::types::ability::Comparator::GE, -1, 0);
        AwaitedRecord {
            crossing: crossing.expect("the threshold is reached"),
            at,
        }
    }

    /// Records an entry of `seat` whose nodes `trace` has interned.
    fn record_entry(trace: &mut PlayTrace, seat: PlayerId, kind: EntryKind) {
        let prior = trace.clone();
        let entry = TraceEntry {
            seat,
            kind,
            depth: 1,
            prompt: PromptClass::Priority,
            next_object_id: 0,
            pile_disclosure: None,
            top: None,
            payments: Default::default(),
        };
        trace.record(&prior, entry, None);
    }

    /// Records the resolution of a triggered ability `seat` controls.
    fn record_resolved(trace: &mut PlayTrace, seat: PlayerId) {
        let node = trace.intern(NodeKey::Unkeyed(trace.entries.len()));
        record_entry(trace, seat, EntryKind::Resolution { node });
    }

    /// The awaited records `trace` holds once P1's entries are discarded from it; `None` when no
    /// trace is left.
    fn awaited_after_p1_discards(trace: PlayTrace) -> Option<(usize, Vec<AwaitedRecord>)> {
        let mut state = GameState::new_two_player(1);
        assert_eq!(trace.window, WindowKey::of(&state));
        state.play_trace = Some(Box::new(trace));
        discard_seat(&mut state, PlayerId(1));
        let kept = state.play_trace?;
        Some((
            kept.entries.len(),
            kept.marks.awaited.iter().cloned().collect(),
        ))
    }

    /// CR 733.2a: a trace whose every entry the discarding seat made is kept for the records it
    /// holds, and is dropped without any.
    #[test]
    fn a_discard_of_every_entry_keeps_the_awaited_records() {
        let mut trace = PlayTrace::new(WindowKey::of(&GameState::new_two_player(1)));
        for _ in 0..2 {
            record_resolved(&mut trace, PlayerId(1));
        }
        assert_eq!(awaited_after_p1_discards(trace.clone()), None);
        trace.marks.awaited.push_back(awaited_record(2));
        assert_eq!(
            awaited_after_p1_discards(trace),
            Some((0, vec![awaited_record(0)]))
        );
    }

    /// CR 104.4b + CR 733.2a: a play or an optional answer ends the loop the records measured, even
    /// where a later discard drops that play or answer from the trace.
    #[test]
    fn a_play_or_an_optional_answer_clears_the_awaited_records() {
        let mut trace = PlayTrace::new(WindowKey::of(&GameState::new_two_player(1)));
        record_resolved(&mut trace, PlayerId(0));
        record_resolved(&mut trace, PlayerId(1));
        trace.marks.awaited.push_back(awaited_record(2));

        let mut played = trace.clone();
        let node = played.intern(NodeKey::Unkeyed(played.entries.len()));
        let play = EntryKind::Play {
            action: GameAction::PassPriority,
            node,
            locus: PlayLocus::Unread,
        };
        record_entry(&mut played, PlayerId(1), play);
        assert_eq!(awaited_after_p1_discards(played), Some((1, vec![])));

        let answer = |optional| EntryKind::Answer {
            action: GameAction::DecideOptionalEffect { accept: true },
            optional,
            asked_by: None,
            cost_move: None,
            point: None,
            ordered: None,
            trigger_source: None,
            hidden_read: None,
            searched_library: None,
        };
        let mut answered = trace.clone();
        record_entry(
            &mut answered,
            PlayerId(1),
            answer(AnswerOptionality::Optional),
        );
        assert_eq!(awaited_after_p1_discards(answered), Some((1, vec![])));

        let mut forced = trace.clone();
        record_entry(
            &mut forced,
            PlayerId(1),
            answer(AnswerOptionality::Mandatory),
        );
        for kept in [trace, forced] {
            assert_eq!(
                awaited_after_p1_discards(kept),
                Some((1, vec![awaited_record(1)]))
            );
        }
    }

    /// Whether each reading of `margins`, one a cycle of two resolutions and each moving its margin
    /// to the next one round, finds the loop still approaching; `source` names each reading's
    /// source.
    fn approaches(
        comparator: crate::types::ability::Comparator,
        margins: &[(i64, i64)],
        source: impl Fn(usize) -> u64,
    ) -> Vec<Approach> {
        let mut state = GameState::new_two_player(1);
        let mut trace = PlayTrace::new(WindowKey::of(&state));
        record_resolved(&mut trace, PlayerId(0));
        state.play_trace = Some(Box::new(trace));
        (0..2 * margins.len())
            .map(|reading| {
                let trace = state.play_trace.as_deref_mut().expect("installed above");
                record_resolved(trace, PlayerId(0));
                record_resolved(trace, PlayerId(1));
                let (first, second) = margins[reading % margins.len()];
                let crossing = awaited_crossing(source(reading), comparator, first, second)
                    .expect("each reading awaits a crossing");
                let (records, approach) = awaited(&state, vec![crossing], 2);
                note_awaited(&mut state, records);
                approach
            })
            .collect()
    }

    /// CR 104.4b: a loop whose distances repeat is found stalled on its second pass, whether each
    /// cycle's condition stands on a source made afresh or one margin swings across its threshold
    /// both ways.
    #[test]
    fn a_loop_that_comes_no_nearer_than_before_is_stalled() {
        use crate::types::ability::Comparator::{GE, GT};
        use Approach::{Nearing, Stalled};
        let fresh = approaches(GE, &[(-3, -2), (-2, -1), (-1, 0)], |reading| reading as u64);
        assert_eq!(
            fresh,
            [Nearing, Nearing, Nearing, Stalled, Stalled, Stalled]
        );
        let swinging = approaches(
            GT,
            &[(-3, -1), (-1, 1), (1, -2), (-2, 0), (0, 2), (2, -3)],
            |_| 1,
        );
        assert_eq!(
            swinging[..6],
            [Nearing, Nearing, Nearing, Stalled, Nearing, Stalled]
        );
        assert_eq!(swinging[6..], [Stalled; 6]);
    }

    /// CR 800.4a: the seats a window starts with are its first look, and a rebuild keeps both
    /// marks with the departure's index remapped to the kept entries. The departure clears the
    /// awaited records, and one made after it is kept where its index meets the departure's.
    #[test]
    fn window_marks_note_a_departure_from_the_first_entry_and_survive_a_rebuild() {
        let mut state = GameState::new_two_player(1);
        let mut trace = PlayTrace::for_window(&state);
        state.players[1].is_eliminated = true;
        trace.marks.awaited.push_back(awaited_record(3));
        trace
            .marks
            .look(crate::game::period_confirm::seats(&state), 4);
        assert_eq!(trace.marks.departed_at, Some(4));
        assert!(trace.marks.awaited.is_empty());
        trace.marks.awaited.push_back(awaited_record(5));
        let kept = trace.marks.kept(&[0, 2, 5]);
        assert_eq!(kept.departed_at, Some(2));
        assert_eq!(kept.awaited, im::Vector::unit(awaited_record(2)));
        assert_eq!(kept.living, BTreeSet::from([PlayerId(0)]));
    }

    #[test]
    fn a_kept_witness_verdict_is_read_only_under_the_out_verdict_it_was_computed_under() {
        use PriorityOut::{Absent, Held};
        let mut state = GameState::new_two_player(1);
        state.play_trace = Some(Box::new(PlayTrace::new(WindowKey::of(&state))));
        note_witnessed(&mut state, 3, Absent, Witnessed::Refused);
        assert_eq!(witnessed(&state, 3, Absent), Some(Witnessed::Refused));
        assert_eq!(witnessed(&state, 3, Held), None);
        let offered = Witnessed::Offered {
            counted_take: crate::analysis::loop_check::CountedTake::Unperformable(
                crate::analysis::loop_check::UnperformableCause::UncontainedChoice,
            ),
            residual: Default::default(),
            period: Default::default(),
            count: crate::analysis::decision_template::IterationCount::WithoutEnd,
            signature: None,
            objects: Default::default(),
        };
        note_witnessed(&mut state, 3, Held, offered.clone());
        assert_eq!(witnessed(&state, 3, Held), Some(offered));
        assert_eq!(witnessed(&state, 3, Absent), Some(Witnessed::Refused));
        assert_eq!(witnessed(&state, 4, Absent), None);
    }

    #[test]
    fn a_kept_order_proof_is_read_only_under_the_outcome_admission_it_was_computed_under() {
        use crate::game::period_confirm::OptionProof::{Continues, Undecided};
        use crate::game::period_confirm::Outcomes::{Admitted, Refused};
        let mut state = GameState::new_two_player(1);
        state.play_trace = Some(Box::new(PlayTrace::new(WindowKey::of(&state))));
        note_order_proof(&mut state, 3, Admitted, Continues);
        assert_eq!(order_proof(&state, 3, Admitted), Some(Continues));
        assert_eq!(order_proof(&state, 3, Refused), None);
        note_order_proof(&mut state, 3, Refused, Undecided);
        assert_eq!(order_proof(&state, 3, Refused), Some(Undecided));
        assert_eq!(order_proof(&state, 3, Admitted), Some(Continues));
        assert_eq!(order_proof(&state, 4, Admitted), None);
        assert_eq!(order_proof(&state, 4, Refused), None);
    }

    #[test]
    fn answer_optionality_is_whether_the_answer_could_be_declined() {
        use AnswerOptionality::{Mandatory, Optional};
        let (player, source) = (PlayerId(0), ObjectId(1));
        let rows = [
            (
                "explore order",
                WaitingFor::ExploreChoice {
                    player,
                    source_id: source,
                    choosable: vec![source],
                    remaining: vec![],
                    pending_effect: effect(source),
                },
                Mandatory,
            ),
            (
                "clash placement",
                WaitingFor::ClashCardPlacement {
                    player,
                    card: source,
                    remaining: vec![],
                    bottom_cards: vec![],
                },
                Mandatory,
            ),
            (
                "remove any number of counters",
                WaitingFor::RemoveCountersChoice {
                    player,
                    available: vec![crate::types::game_state::CounterRemovalBudget {
                        object_id: source,
                        counters: vec![(CounterType::Plus1Plus1, 2)],
                    }],
                    max_total: None,
                    min_total: 0,
                    optionality: Mandatory,
                    result_producer: None,
                    pending_effect: effect(source),
                },
                Optional,
            ),
            (
                "keep any number within total power",
                WaitingFor::KeepWithinTotalPowerChoice {
                    player,
                    target_player: player,
                    eligible: vec![source],
                    cap: 4,
                    choose_filter: TargetFilter::Any,
                    sacrifice_filter: TargetFilter::Any,
                    chooser_scope: Default::default(),
                    source_id: source,
                    source_controller: player,
                    remaining_players: vec![],
                    all_kept: vec![],
                    scoped_players: vec![],
                },
                Optional,
            ),
            (
                "redistribute any number of life totals",
                WaitingFor::RedistributeLifeTotals {
                    player,
                    options: vec![],
                },
                Optional,
            ),
            ("choose new targets", retarget(RetargetScope::All), Optional),
            (
                "change the target",
                retarget(RetargetScope::Single),
                Mandatory,
            ),
            (
                "mulligan",
                WaitingFor::MulliganDecision {
                    pending: vec![MulliganDecisionEntry {
                        player,
                        mulligan_count: 0,
                        free_reveals_taken: 0,
                        phase: MulliganDecisionPhase::Declare,
                    }],
                    free_first_mulligan: false,
                    declared: Vec::new(),
                },
                Optional,
            ),
            (
                "sacrificial mana source",
                WaitingFor::ManaSourceSelection {
                    player,
                    options: vec![],
                    convoke_mode: None,
                },
                Optional,
            ),
            (
                "discard any number of cards",
                discard_choice(true, 0),
                Optional,
            ),
            (
                "discard one or more cards",
                discard_choice(true, 1),
                Mandatory,
            ),
            ("discard two cards", discard_choice(false, 0), Mandatory),
            (
                "find a card for one description",
                search_choice(crate::types::ability::SearchSelectionConstraint::None),
                Mandatory,
            ),
            // Journey for the Elixir: each described card may be left unfound.
            (
                "find a card for each of several descriptions",
                search_choice(
                    crate::types::ability::SearchSelectionConstraint::MatchEachFilter {
                        filters: vec![TargetFilter::Any, TargetFilter::Any],
                    },
                ),
                Optional,
            ),
            ("return a card", effect_zone_choice(1, 0, false), Mandatory),
            ("up to one card", effect_zone_choice(1, 0, true), Optional),
            (
                "one or more cards",
                effect_zone_choice(3, 1, true),
                Mandatory,
            ),
        ];
        let select = GameAction::SelectCards { cards: vec![] };
        let priority = WaitingFor::Priority { player };
        let land_drop = GameAction::PlayLand {
            object_id: source,
            card_id: CardId(1),
        };
        let answers = rows
            .iter()
            .map(|(label, prompt, expected)| (*label, prompt, &select, *expected))
            .chain([
                ("land drop at priority", &priority, &land_drop, Optional),
                (
                    "pass at priority",
                    &priority,
                    &GameAction::PassPriority,
                    Mandatory,
                ),
            ]);
        let misclassified: Vec<&str> = answers
            .filter(|(_, prompt, action, expected)| {
                let optional = match classify(action, prompt) {
                    Choice::Answer(answer) => Some(answer_optionality(prompt, answer)),
                    _ => None,
                };
                optional != Some(*expected)
            })
            .map(|(label, ..)| label)
            .collect();
        assert_eq!(misclassified, Vec::<&str>::new());
    }

    /// CR 104.4b + CR 733.4: a loop decision is an answer with more than one option; a pass
    /// and a single forced option are none.
    #[test]
    fn answered_choice_is_an_answer_with_more_than_one_option() {
        use AnswerOptionality::{Mandatory, Optional};
        let (player, source) = (PlayerId(0), ObjectId(1));
        let reveal = |cards: Vec<ObjectId>| WaitingFor::RevealChoice {
            player,
            cards,
            filter: TargetFilter::Any,
            optional: false,
            decline_runs_continuation: false,
            library_arranger: None,
            cardinality: crate::types::ability::ObjectSelectionCardinality::SINGLE,
            purpose: crate::types::game_state::RevealChoicePurpose::PickFromRevealed,
            pending_mana_ability: None,
        };
        let may = WaitingFor::OptionalEffectChoice {
            player,
            decision_subject_id: None,
            source_id: source,
            source_display_name: Default::default(),
            description: None,
            may_trigger_key: None,
            same_card_may_trigger_choice_available: false,
        };
        let order = WaitingFor::OrderTriggers {
            player,
            triggers: vec![],
        };
        let priority = WaitingFor::Priority { player };
        let select = |cards: Vec<ObjectId>| GameAction::SelectCards { cards };
        let rows = [
            (
                "declined may",
                &may,
                GameAction::DecideOptionalEffect { accept: false },
                Some(Optional),
            ),
            (
                "accepted may",
                &may,
                GameAction::DecideOptionalEffect { accept: true },
                Some(Optional),
            ),
            (
                "trigger order",
                &order,
                GameAction::OrderTriggers { order: vec![1, 0] },
                Some(Mandatory),
            ),
            ("pass", &priority, GameAction::PassPriority, None),
        ];
        let one_card = reveal(vec![source]);
        let two_cards = reveal(vec![source, ObjectId(2)]);
        // CR 107.1c: with "any number", one eligible card still has two legal answers (none, or
        // it), so the prompt is neither forced nor mandatory.
        let mut any_number_one_card = reveal(vec![source]);
        if let WaitingFor::RevealChoice { cardinality, .. } = &mut any_number_one_card {
            *cardinality = crate::types::ability::ObjectSelectionCardinality::AnyNumber;
        }
        let reveals = [
            (
                "one-card forced reveal",
                &one_card,
                select(vec![source]),
                None,
            ),
            (
                "two-card reveal",
                &two_cards,
                select(vec![source]),
                Some(Mandatory),
            ),
            (
                "one-card any-number reveal",
                &any_number_one_card,
                select(vec![source]),
                Some(Optional),
            ),
        ];
        let misread: Vec<&str> = rows
            .iter()
            .chain(reveals.iter())
            .filter(|(_, prompt, action, expected)| answered_choice(action, prompt) != *expected)
            .map(|(label, ..)| *label)
            .collect();
        assert_eq!(misread, Vec::<&str>::new());
    }

    /// CR 603.5 + CR 104.4b: an optional remembered answer is an entry of its seat; a mandatory
    /// one and every answer under Off are tally marks only.
    #[test]
    fn the_remembered_answer_authority_records_only_optional_answers_while_recording() {
        use crate::types::game_state::LoopDetectionMode;
        let entries = |state: &GameState| {
            state
                .play_trace
                .as_deref()
                .map_or_else(Vec::new, |trace| trace.entries.iter().cloned().collect())
        };
        let _boundary = BoundaryDepth::enter();
        let mut state = GameState::new_two_player(1);
        state.loop_detection = LoopDetectionMode::Interactive;
        let tally = state.loop_decision_tally;
        state.record_remembered_answer(PlayerId(1), AnswerOptionality::Optional);
        let recorded = entries(&state);
        assert_eq!(recorded.len(), 1);
        assert_eq!(recorded[0].seat, PlayerId(1));
        assert_eq!(
            recorded[0].kind,
            EntryKind::Remembered {
                asked_by: None,
                hidden_read: None
            }
        );
        assert_eq!(state.loop_decision_tally.optional, tally.optional + 1);

        state.record_remembered_answer(PlayerId(1), AnswerOptionality::Mandatory);
        assert_eq!(entries(&state).len(), 1);
        assert_eq!(state.loop_decision_tally.decision, tally.decision + 1);

        // Held through a priority pass, then recorded once the pass's resolutions are.
        let before = stack_before_resolution(&mut state).expect("recording");
        state.record_remembered_answer(PlayerId(0), AnswerOptionality::Optional);
        assert_eq!(entries(&state).len(), 1);
        record_resolutions(&mut state, &before, 0);
        let recorded = entries(&state);
        assert_eq!(recorded.len(), 2);
        assert_eq!(recorded[1].seat, PlayerId(0));

        let mut off = GameState::new_two_player(1);
        off.loop_detection = LoopDetectionMode::Off;
        off.record_remembered_answer(PlayerId(1), AnswerOptionality::Optional);
        assert!(off.play_trace.is_none());
        assert_eq!(off.loop_decision_tally.optional, tally.optional + 1);
    }

    /// CR 401.2 + CR 608.2d: a stored decline given while its asking resolution's drawn card is
    /// in view is stamped by what that resolution moved when the priority pass is recorded, even
    /// when that pass runs inside an auto-pass setting and a later play moves the drawn card.
    #[test]
    fn a_held_stored_answer_is_stamped_by_its_asking_resolution_not_a_later_play() {
        use crate::game::scenario::GameScenario;
        use crate::game::scenario_db::GameScenarioDbExt;
        use crate::types::game_state::{
            AutoMayChoice, AutoPassRequest, CastPaymentMode, LoopDetectionMode,
            MayTriggerAutoChoiceScope,
        };
        use crate::types::mana::{ManaType, ManaUnit};
        use crate::types::phase::Phase;
        let db = crate::test_support::shared_card_db();
        let (p0, p1) = (PlayerId(0), PlayerId(1));
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        scenario.add_real_card(p0, "Earthcraft", Zone::Battlefield, db);
        let chulane = scenario.add_real_card(p0, "Chulane, Teller of Tales", Zone::Battlefield, db);
        scenario.add_real_card(p0, "Island", Zone::Battlefield, db);
        let drake = scenario.add_real_card(p0, "Shrieking Drake", Zone::Hand, db);
        // A vanilla second creature spell, so no prompt is answered between the stored decline
        // and the land play.
        let bears = scenario.add_real_card(p0, "Grizzly Bears", Zone::Hand, db);
        for seat in [p0, p1] {
            for _ in 0..5 {
                scenario.add_real_card(seat, "Island", Zone::Library, db);
            }
        }
        scenario.with_mana_pool(
            p0,
            [ManaType::Blue, ManaType::Green, ManaType::Green]
                .into_iter()
                .map(|color| ManaUnit::new(color, ObjectId(0), false, vec![]))
                .collect(),
        );
        let mut runner = scenario.build();
        runner.state_mut().loop_detection = LoopDetectionMode::Interactive;
        let cast = |state: &GameState, id: ObjectId| GameAction::CastSpell {
            object_id: id,
            card_id: state.objects[&id].card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        };
        let remembered = |state: &GameState| -> Vec<Option<ObjectId>> {
            state.play_trace.as_deref().map_or_else(Vec::new, |trace| {
                trace
                    .entries
                    .iter()
                    .filter_map(|entry| match entry.kind {
                        EntryKind::Remembered { hidden_read, .. } => Some(hidden_read),
                        _ => None,
                    })
                    .collect()
            })
        };

        runner
            .act(cast(runner.state(), drake))
            .expect("P0 casts the Drake");
        for _ in 0..2 {
            runner
                .act(GameAction::PassPriority)
                .expect("both seats pass");
        }
        runner
            .act(GameAction::DecideOptionalEffectAndRemember {
                choice: AutoMayChoice::Decline,
                scope: MayTriggerAutoChoiceScope::ExactInstance,
            })
            .expect("P0 declines Chulane's land drop and remembers it");
        for _ in 0..40 {
            let state = runner.state();
            let action = match &state.waiting_for {
                WaitingFor::EffectZoneChoice { cards, .. } => GameAction::SelectCards {
                    cards: cards
                        .iter()
                        .copied()
                        .filter(|id| state.objects[id].name == "Shrieking Drake")
                        .collect(),
                },
                WaitingFor::Priority { .. } if state.stack.is_empty() => break,
                _ => GameAction::PassPriority,
            };
            runner
                .act(action)
                .expect("the Drake resolves and returns itself");
        }
        let before = remembered(runner.state());

        let state = runner.state();
        assert!(state.stack.is_empty() && state.players[0].hand.contains(&bears));
        let drawn: Vec<ObjectId> = state.players[0].library.iter().copied().collect();
        runner
            .act(cast(state, bears))
            .expect("P0 casts Grizzly Bears");
        let entries_at_cast = runner
            .state()
            .play_trace
            .as_deref()
            .map_or(0, |t| t.entries.len());
        runner
            .act(GameAction::SetAutoPass {
                mode: AutoPassRequest::UntilStackEmpty,
            })
            .expect("P0 resolves the stack through an auto-pass session");
        let state = runner.state();
        assert!(
            state.stack.is_empty()
                && matches!(state.waiting_for, WaitingFor::Priority { player } if player == p0),
            "reach: Chulane's trigger and the Bears resolved inside the auto-pass: {:?} {:?}",
            state.waiting_for,
            state.stack
        );
        let trace = state.play_trace.as_deref().expect("recording");
        assert!(
            !trace
                .entries
                .iter()
                .skip(entries_at_cast)
                .any(|entry| matches!(entry.kind, EntryKind::Answer { .. })),
            "reach: the passes that resolved the trigger are no recorded answers"
        );
        let island = state.players[0]
            .hand
            .iter()
            .copied()
            .find(|id| drawn.contains(id))
            .expect("reach: the trigger drew an Island from the library");
        runner
            .act(GameAction::PlayLand {
                object_id: island,
                card_id: runner.state().objects[&island].card_id,
            })
            .expect("P0 plays the drawn Island");
        let state = runner.state();
        assert_eq!(state.objects[&island].zone, Zone::Battlefield, "reach");

        let after = remembered(state);
        assert_eq!(
            after.len(),
            before.len() + 1,
            "reach: the store answered the drop"
        );
        assert_eq!(after.last(), Some(&None), "{chulane:?}");
    }

    /// CR 733.2a: proposing, answering or declining a shortcut or a Resolve All is not a game
    /// choice, so the trace records none of them; a pass and a concession stay passes.
    #[test]
    fn negotiation_actions_are_settings() {
        use crate::analysis::decision_template::IterationCount;
        use crate::analysis::loop_check::ShortcutResponse;
        use crate::types::actions::{
            PrecastCopyShortcutResponse, ResolveAllConsentDecision, ResolveAllScope,
        };
        let prompt = WaitingFor::Priority {
            player: PlayerId(0),
        };
        let negotiations = [
            GameAction::DeclareShortcut {
                count: IterationCount::Fixed(1),
                template: None,
            },
            GameAction::RespondToShortcut {
                response: ShortcutResponse::Accept,
            },
            GameAction::DeclineShortcut,
            GameAction::PrecastCopyShortcut {
                epoch: 0,
                response: PrecastCopyShortcutResponse::Decline,
            },
            GameAction::BeginResolveAll {
                max_resolutions: 1,
                scope: ResolveAllScope::Shared,
            },
            GameAction::RespondResolveAllConsent {
                epoch: 0,
                decision: ResolveAllConsentDecision::Grant,
            },
            GameAction::RevokeResolveAllConsent {
                epoch: 0,
                representative: PlayerId(1),
            },
        ];
        for action in &negotiations {
            assert!(
                matches!(classify(action, &prompt), Choice::Setting),
                "{action:?}"
            );
        }
        for action in [
            GameAction::PassPriority,
            GameAction::Concede {
                player_id: PlayerId(0),
            },
        ] {
            assert!(
                matches!(classify(&action, &prompt), Choice::Answer(Answer::Pass)),
                "{action:?}"
            );
        }
    }

    /// CR 104.4b + CR 603.2 + CR 733.2a: a trigger resolving twice a period at the frame's depth
    /// starts its span at the resolution with the frame's entry beneath it, for a mandatory
    /// recurrence and for an optional trigger alike.
    #[test]
    fn a_recurring_trigger_span_starts_where_the_frame_entry_was_beneath() {
        let stack = |names: &[&str]| -> im::Vector<StackEntry> {
            names
                .iter()
                .map(|name| StackEntry {
                    id: ObjectId(1),
                    source_id: ObjectId(1),
                    controller: PlayerId(0),
                    kind: StackEntryKind::TriggeredAbility {
                        source_id: ObjectId(1),
                        ability: effect(ObjectId(1)),
                        condition: None,
                        trigger_event: None,
                        description: None,
                        source_name: (*name).to_string(),
                        subject_match_count: None,
                        damage_total: None,
                        die_result: None,
                        provenance: None,
                    },
                })
                .collect()
        };
        for (top, optional, cause) in [
            ("Soul Warden", false, NamingCause::MandatoryRecurrence),
            ("Suture Priest", true, NamingCause::TriggerTop),
        ] {
            let mut trace = PlayTrace::new(WindowKey::of(&GameState::new_two_player(1)));
            let node = trace.intern(NodeKey::Unkeyed(0));
            for beneath in ["Animate Dead", "Worldgorger Dragon"] {
                let at = trace.entries.len();
                let prior = trace.clone();
                let entry = TraceEntry {
                    seat: PlayerId(0),
                    kind: EntryKind::Resolution { node },
                    depth: 2,
                    prompt: PromptClass::Priority,
                    next_object_id: 0,
                    pile_disclosure: None,
                    top: None,
                    payments: Default::default(),
                };
                trace.record(&prior, entry, None);
                let before = stack(&[beneath, top]);
                trace.beneath.insert(at, beneath_identity(&before, 0));
            }
            if optional {
                trace.optional_triggers.insert(node);
            }
            let frame = stack(&["Animate Dead", top]);
            assert_eq!(
                trigger_top_cause(&trace, node, &frame),
                Some((0, cause)),
                "{top}"
            );
        }
    }

    /// CR 603.3b + CR 117.3d: under a standing auto-pass for both players, the Soul's Attendant
    /// ("Whenever another creature enters, you may gain 1 life") triggers from two Ambush Vipers
    /// resolving in turn go on the stack in separate batches, though only passes separate them.
    #[test]
    fn triggers_placed_across_automatic_passes_are_placed_apart() {
        use crate::game::scenario::{GameScenario, P0, P1};
        use crate::game::scenario_db::GameScenarioDbExt;
        use crate::types::actions::GameAction;
        use crate::types::game_state::{LoopDetectionMode, PriorityPassingMode};
        let db = crate::test_support::shared_card_db();
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        scenario.add_real_card(P0, "Soul's Attendant", Zone::Battlefield, db);
        let vipers = [(); 2].map(|()| scenario.add_real_card(P0, "Ambush Viper", Zone::Hand, db));
        for _ in 0..4 {
            scenario.add_real_card(P0, "Forest", Zone::Battlefield, db);
        }
        for seat in [P0, P1] {
            for _ in 0..5 {
                scenario.add_real_card(seat, "Island", Zone::Library, db);
            }
        }
        let mut runner = scenario.build();
        runner.state_mut().loop_detection = LoopDetectionMode::Interactive;
        for viper in vipers {
            drop(runner.cast(viper).commit());
        }
        for seat in [P1, P0] {
            crate::game::engine::select_priority_passing_mode(
                runner.state_mut(),
                seat,
                PriorityPassingMode::AutoPass,
            )
            .expect("a seat may set its own mode");
        }
        runner
            .act(GameAction::PassPriority)
            .expect("P0 may pass priority");
        let prompted = |state: &GameState| {
            matches!(state.waiting_for, WaitingFor::OptionalEffectChoice { .. })
        };
        assert!(prompted(runner.state()), "reach: the first trigger asks");
        runner
            .act(GameAction::DecideOptionalEffect { accept: true })
            .expect("P0 may gain the life");
        let state = runner.state();
        assert!(prompted(state), "reach: the second trigger asks");
        assert_eq!(
            state.players[0].life, 21,
            "reach: the first trigger resolved"
        );
        let trace = state.play_trace.as_deref().expect("the step's trace");
        let mut placed: Vec<(usize, Placement)> = trace
            .placed
            .iter()
            .map(|(at, placed)| (*at, *placed))
            .collect();
        placed.sort_by_key(|(at, _)| *at);
        let nodes: Vec<Option<usize>> = placed
            .iter()
            .map(|(at, _)| match trace.entries[*at].kind {
                EntryKind::Resolution { node } => Some(node),
                _ => None,
            })
            .collect();
        assert!(
            nodes.len() == 2 && nodes[0].is_some() && nodes[0] == nodes[1],
            "reach: two resolutions of one trigger {nodes:?}"
        );
        assert_ne!(
            placed[0].1, placed[1].1,
            "the two Soul's Attendant triggers"
        );
    }

    /// CR 603.3b + CR 405.5 + CR 701.6a: Young Pyromancer's "Whenever you cast an instant or
    /// sorcery spell, create a 1/1 red Elemental creature token" triggers from Lightning Bolt and
    /// Stifle ("Counter target activated or triggered ability.") lose their placements as they
    /// leave the stack, the Stifle trigger by resolving and the Bolt trigger by being countered.
    #[test]
    fn a_trigger_that_leaves_the_stack_loses_its_placement() {
        use crate::game::scenario::{GameScenario, P0, P1};
        use crate::game::scenario_db::GameScenarioDbExt;
        let db = crate::test_support::shared_card_db();
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        scenario.add_real_card(P0, "Young Pyromancer", Zone::Battlefield, db);
        let bolt = scenario.add_real_card(P0, "Lightning Bolt", Zone::Hand, db);
        let stifle = scenario.add_real_card(P0, "Stifle", Zone::Hand, db);
        scenario.add_real_card(P0, "Mountain", Zone::Battlefield, db);
        scenario.add_real_card(P0, "Island", Zone::Battlefield, db);
        let mut runner = scenario.build();
        let (countered, resolved) = {
            let mut bolt_cast = runner.cast(bolt).target_player(P1).commit();
            let countered = bolt_cast.state().stack.back().expect("a trigger").id;
            let stifle_cast = bolt_cast.cast(stifle).target_object(countered).commit();
            let state = stifle_cast.state();
            let names: Vec<&str> = state
                .stack
                .iter()
                .map(|entry| match &entry.kind {
                    StackEntryKind::TriggeredAbility { source_name, .. } => source_name.as_str(),
                    _ => state.objects[&entry.id].name.as_str(),
                })
                .collect();
            assert_eq!(
                names,
                [
                    "Lightning Bolt",
                    "Young Pyromancer",
                    "Stifle",
                    "Young Pyromancer"
                ],
                "reach"
            );
            let resolved = state.stack.back().expect("a trigger").id;
            for entry in [countered, resolved] {
                assert!(state.trigger_placements.of(entry).is_some(), "reach");
            }
            (countered, resolved)
        };
        let elementals = |state: &GameState| {
            state
                .battlefield
                .iter()
                .filter(|id| state.objects[id].is_token)
                .count()
        };

        runner.resolve_top();
        let state = runner.state();
        assert_eq!(elementals(state), 1, "reach: the Stifle trigger resolved");
        assert_eq!(state.trigger_placements.of(resolved), None, "resolved");
        assert!(
            state.trigger_placements.of(countered).is_some(),
            "still on the stack"
        );

        runner.resolve_top();
        let state = runner.state();
        assert_eq!(state.stack.len(), 1, "reach: Stifle resolved");
        assert_eq!(
            elementals(state),
            1,
            "reach: the Bolt trigger was countered"
        );
        assert_eq!(state.trigger_placements.of(countered), None, "countered");
    }

    /// CR 603.3b: of two Brain Maggot triggers put on the stack together, the second is no new
    /// point of the repetition, so the period starts at the first; triggers placed in separate
    /// batches each start one, whatever the stack's shape. No card text is exercised.
    #[test]
    fn a_batched_siblings_resolution_is_passed_over_as_a_period_start() {
        let stack = |names: &[&str]| -> im::Vector<StackEntry> {
            names
                .iter()
                .map(|name| StackEntry {
                    id: ObjectId(1),
                    source_id: ObjectId(1),
                    controller: PlayerId(0),
                    kind: StackEntryKind::TriggeredAbility {
                        source_id: ObjectId(1),
                        ability: effect(ObjectId(1)),
                        condition: None,
                        trigger_event: None,
                        description: None,
                        source_name: (*name).to_string(),
                        subject_match_count: None,
                        damage_total: None,
                        die_result: None,
                        provenance: None,
                    },
                })
                .collect()
        };
        let start = |first_on: &str, placements: [u64; 2]| {
            let mut trace = PlayTrace::new(WindowKey::of(&GameState::new_two_player(1)));
            let node = trace.intern(NodeKey::Unkeyed(0));
            for ((depth, before), placed) in [
                (3, stack(&["Rest in Peace", first_on, "Brain Maggot"])),
                (2, stack(&["Rest in Peace", "Brain Maggot"])),
            ]
            .into_iter()
            .zip(placements)
            {
                let at = trace.entries.len();
                let prior = trace.clone();
                let entry = TraceEntry {
                    seat: PlayerId(0),
                    kind: EntryKind::Resolution { node },
                    depth,
                    prompt: PromptClass::Priority,
                    next_object_id: 0,
                    pile_disclosure: None,
                    top: None,
                    payments: Default::default(),
                };
                trace.record(&prior, entry, None);
                trace.beneath.insert(at, beneath_identity(&before, 0));
                trace.placed.insert(at, Placement(placed));
            }
            let frame = stack(&[
                "Rest in Peace",
                "Animate Dead",
                "Worldgorger Dragon",
                "Brain Maggot",
            ]);
            period_start(&trace, node, &frame, None)
        };
        assert_eq!(start("Brain Maggot", [1, 1]), Some(0), "batched");
        assert_eq!(start("Brain Maggot", [1, 2]), Some(1), "separate");
        assert_eq!(start("Animate Dead", [1, 2]), Some(1), "lone");
    }

    /// CR 733.1b + CR 733.2a: a carried trigger's span holding an optional answer and no play is
    /// named at the trigger's return when its cycle is all triggers; a play in the span, a cycle
    /// with a play, or only mandatory answers names nothing. No card text is exercised.
    #[test]
    fn a_carried_trigger_span_with_an_optional_answer_and_no_play_is_named() {
        let mut state = GameState::new_two_player(1);
        state.stack.push_back(StackEntry {
            id: ObjectId(1),
            source_id: ObjectId(1),
            controller: PlayerId(0),
            kind: StackEntryKind::TriggeredAbility {
                source_id: ObjectId(1),
                ability: effect(ObjectId(1)),
                condition: None,
                trigger_event: None,
                description: None,
                source_name: String::new(),
                subject_match_count: None,
                damage_total: None,
                die_result: None,
                provenance: None,
            },
        });
        let key = NodeKey::Unkeyed(0);
        let entry = |kind| TraceEntry {
            seat: PlayerId(0),
            kind,
            depth: 0,
            prompt: PromptClass::Other,
            next_object_id: 0,
            pile_disclosure: None,
            top: None,
            payments: Default::default(),
        };
        let answer = |optional| EntryKind::Answer {
            action: GameAction::DeclareAttackers {
                attacks: vec![],
                bands: vec![],
            },
            optional,
            asked_by: None,
            cost_move: None,
            point: None,
            ordered: None,
            trigger_source: None,
            hidden_read: None,
            searched_library: None,
        };
        let span = |kinds: Vec<EntryKind>| {
            let mut trace = PlayTrace::new(WindowKey::of(&state));
            trace.intern(key.clone());
            for kind in kinds {
                trace.append(None, entry(kind), None);
            }
            CarriedSpan {
                key: key.clone(),
                seat: PlayerId(0),
                reach: PeriodReach::Combat,
                trace,
            }
        };
        let carrying = |answered: Vec<NodeKey>| {
            im::HashMap::unit(
                PlayerId(0),
                CarryingIndex {
                    answered,
                    ..CarryingIndex::default()
                },
            )
        };
        let cause =
            |kinds, answered| carried_cause(&state, PlayerId(0), &span(kinds), &carrying(answered));
        let play = EntryKind::Play {
            action: GameAction::PassPriority,
            node: 0,
            locus: PlayLocus::Unread,
        };
        let resolution = EntryKind::Resolution { node: 0 };
        let optional = || vec![resolution.clone(), answer(AnswerOptionality::Optional)];
        assert_eq!(
            cause(optional(), vec![key.clone()]),
            Some(NamingCause::TriggerTop)
        );
        assert_eq!(cause(optional(), vec![]), None);
        let mut played = optional();
        played.push(play);
        assert_eq!(cause(played, vec![key.clone()]), None);
        assert_eq!(
            cause(
                vec![resolution.clone(), answer(AnswerOptionality::Mandatory)],
                vec![key.clone()]
            ),
            None
        );
    }
}
