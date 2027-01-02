//! CR 733.2a: the confirmer. It replays a candidate period the play trace names, twice, from the
//! priority frame it is asked at, on the proposer's own information set, and certifies the
//! replay's frames through the recurrence cover and the sign check. A period that spends
//! something of its proposer's own is not shown to repeat; it is counted by replaying it until a
//! repetition is refused.
//!
//! The trace (`play_trace`) records and names; this module decides whether a named span is a
//! period a shortcut may repeat.

use crate::game::object_reads::Reader;
use std::cell::LazyCell;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::mem::discriminant;

use serde::{Deserialize, Serialize};

use crate::analysis::decision_template::{
    AnnouncementSubject, ChoicePoint, DecisionSlot, DecisionTemplate, MayChoiceOption,
    PinnedDecision, Ranking, ShortcutDecisionSchema, TargetPin, TargetSchedule,
};
use crate::analysis::headroom::PeriodExcursions;
use crate::analysis::loop_check::{LoopCertificate, WinKind};
use crate::analysis::resource::{
    admitted_only_as_self_multiplying, certify_instructed_library_departure,
    driving_resources_non_decreasing_carried, frame_without, survived_repetitions, AnswerCards,
    CertifiedInstructedDeparture, CleanupBound, CleanupPair, CounterClass, ExecutedSources,
    FunctioningComparator, ObjectClass, ObjectGrowthVerdict, PredictedDeparture, RecurrenceCover,
    ResourceVector,
};
use crate::game::casting_costs::AutoTaps;
use crate::game::engine::{
    announced_target_pins, apply_for_seat_with_mode, certify_object_growth_frames,
    clear_frame_bookkeeping, counted_offer, derived_fodder_classes, has_no_loss_axis,
    minted_battlefield_ids, object_decision_source, period_sign_check, pinnable_mana_color,
    pinned_decisions_to_points, proliferate_pins, relieved_period_delta, repetition_budget,
    replay_bounded_offer, EngineError, PeriodSign, PublicFinalizeMode, SimulationProbeGuard,
    MAX_OBJECT_GROWTH,
};
use crate::game::mana_payment::{select_convoke_taps, ConvokeTapOrder, LifePayment};
use crate::game::period_batch::{
    checked_to, leave_to_take, left_to_take, work_spent, CheckedWork, Survival,
};
use crate::game::play_trace::{
    self, AnswerOptionality, CostChoices, CostMove, EntryKind, NamedSpan, PeriodReach, PlayLocus,
    PromptClass, TraceEntry,
};
use crate::types::ability::LifeGainBasis;
use crate::types::ability::{CoinFlipCall, Comparator, ObjectSelectionCardinality, TargetRef};
use crate::types::actions::GameAction;
use crate::types::events::{CoinFlipReading, GameEvent, LossReason};
use crate::types::game_state::{
    CostResume, GameState, LKISnapshot, ManaChoiceContext, MayTriggerAutoChoiceRecord, PayCostKind,
    PriorityPassingMode, PriorityYield, ReplacementAutoChoiceRecord, StackEntry, StackEntryKind,
    WaitingFor, YieldTarget,
};
use crate::types::identifiers::ObjectId;
use crate::types::mana::{ManaCost, ManaPool, ManaUnit};
use crate::types::phase::PhaseStop;
use crate::types::player::PlayerId;
use crate::types::resolved_commands::{
    DrawnResult, ManaPaymentRecipient, ResolvedRulesCommand, RulesExecutionNodeRef,
};

/// Why the confirmer did not confirm a span, in the order its stages read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OfferRefusal {
    /// CR 733.3: optional plays or answers from more than one player.
    Fragmented { seats: Vec<PlayerId> },
    /// Engine policy under CR 733.2a: a span is offered to the player whose optional plays and
    /// answers it is made of; the holder is not offered `seat`'s span.
    ForeignSeat { seat: PlayerId },
    /// CR 733.2a: a replayed action's next action turns on a game event's outcome its holder can't
    /// predict.
    UnpredictableOutcome { source: OutcomeSource },
    /// A prompt the replay reached that no recorded answer answers.
    UnanswerablePrompt,
    /// CR 733.2a: the reducer rejected a replayed play.
    IllegalReplayedPlay,
    /// CR 400.7: an object a replayed cost moved arrived somewhere other than where it did.
    ArrivalDiverged,
    /// CR 733.2a: a take's repetition fired triggers or moved published axes other than the
    /// holder's-view replay of it did.
    RepetitionDiverged,
    /// CR 733.1b: the step ended or the game ended before the period came round again, or its
    /// holder survives no repetition of it (CR 733.2a).
    NoRecurrence,
    /// The replay's frames do not cover one another.
    Cover(ObjectGrowthVerdict),
    /// The period makes no progress for its controller.
    NoAxis,
    /// The replayed play or answer settled a player-counter or energy change the engine cannot
    /// represent. This is an engine limit, not a rules outcome: the replay propagates it so the
    /// public shortcut entry can reject the take instead of silently stopping the repetition.
    LifeChangeUnrepresentable { player: PlayerId },
    /// CR 733.2a: the period's growth copies its own trigger's source, each repetition resolves
    /// more than the last and a loss may end it, which neither the law, the unbounded road's, nor
    /// the threshold, a repeated loss's, counts.
    UncertifiedMultiplier,
}

/// The game event whose outcome an [`OfferRefusal::UnpredictableOutcome`] turns on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutcomeSource {
    /// CR 705.1 + CR 706.1 + CR 701.9b: a coin flip, die roll or random choice.
    Random,
    /// CR 401.2 + CR 402.3: a card the holder's view hid.
    HiddenCard,
}

/// One recorded play or answer of a period, as the replay makes it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct PeriodItem {
    seat: PlayerId,
    action: GameAction,
    /// For a play: the stack depth and prompt class it was made at.
    play: Option<(usize, PromptClass)>,
    /// An answer the instruction asking it did not let its chooser decline.
    mandatory_answer: bool,
    /// The object-id counter when it was recorded.
    next_object_id: u64,
    /// Ids from here up to `next_object_id` were minted in the period before it was recorded.
    minted_since: u64,
    /// Ids from here up to `next_object_id` were minted in the repetition before it was recorded,
    /// which an id the replay no longer holds is rebound from.
    #[serde(default)]
    repetition_since: u64,
    cost_move: Option<CostMove>,
    /// The decision point the answer was made at, which the every-option proof enumerates.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    point: Option<ChoicePoint>,
    /// CR 603.3b: for a trigger order, the triggers it placed, in the order it placed them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    ordered: Option<Vec<Label>>,
    /// CR 603.3d: for a trigger's target answer, the trigger's source.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    trigger_source: Option<ObjectId>,
    /// For a play: the entry on top of the stack it was made over.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    top: Option<TopOfStack>,
    /// For an answer: see `EntryKind::Answer::hidden_read`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    hidden_read: Option<ObjectId>,
    /// For an answer: see `EntryKind::Answer::searched_library`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    searched_library: Option<PlayerId>,
    /// See `TraceEntry::payments`.
    #[serde(default, skip_serializing_if = "Payments::is_empty")]
    payments: Payments,
}

impl PeriodItem {
    /// CR 733.2a + CR 117.3c + CR 405.5: a recorded play is made at its seat's priority, with the
    /// stack at its depth and the entry it held priority over on top.
    fn due(&self, replay: &GameState, end: &FrameEnd) -> bool {
        let depth = end.depth_at(replay);
        matches!(replay.waiting_for, WaitingFor::Priority { player } if player == self.seat)
            && self.play == Some((depth, PromptClass::Priority))
            && (depth <= end.standing_depth || top_of_stack(replay) == self.top)
    }

    /// CR 400.7 + CR 111.7: an object the period minted before this item was recorded, or one the
    /// repetition minted that the replay no longer holds, is the replay's object minted at the
    /// same point; every other object is the one recorded.
    fn rebound_id(&self, id: ObjectId, replay: &GameState) -> ObjectId {
        rebound_minted(
            id,
            self.minted(id, replay),
            replay.next_object_id.wrapping_sub(self.next_object_id),
        )
    }

    /// The ids `rebound_id` rebinds when it reads `id`: from the repetition's floor when the replay
    /// no longer holds `id`, otherwise from the period's.
    fn minted(&self, id: ObjectId, replay: &GameState) -> std::ops::Range<u64> {
        minted_range(
            id,
            replay,
            self.minted_since,
            self.repetition_since,
            self.next_object_id,
        )
    }

    /// CR 400.7: whether `id` is an object the period minted before this item was recorded, or
    /// one the repetition minted that the replay no longer holds, a new object in each repetition.
    fn minted_before(&self, id: ObjectId, replay: &GameState) -> bool {
        self.minted(id, replay).contains(&id.0)
    }

    /// The source of the trigger this target answer was made for, as `replay` names it.
    fn rebound_trigger_source(&self, replay: &GameState) -> Option<ObjectId> {
        self.trigger_source.map(|id| self.rebound_id(id, replay))
    }

    /// The source of the resolution this answer's hidden card was drawn by, as `replay` names it.
    fn rebound_hidden_read(&self, replay: &GameState) -> Option<ObjectId> {
        self.hidden_read.map(|id| self.rebound_id(id, replay))
    }

    /// CR 603.3d + CR 601.2c: a target answer belongs to the trigger it was announced for, or to
    /// the cast or activation (CR 602.2b) when it was announced for none.
    fn answers_prompt(&self, replay: &GameState) -> bool {
        let prompt_trigger = match &replay.waiting_for {
            WaitingFor::TriggerTargetSelection { source_id, .. } => *source_id,
            _ => None,
        };
        !matches!(
            self.action,
            GameAction::ChooseTarget { .. } | GameAction::SelectTargets { .. }
        ) || self.rebound_trigger_source(replay) == prompt_trigger
    }
}

/// CR 405.5: the least stack depth `items` make a play at, above which a performance stacks.
fn floor_of(items: &[PeriodItem]) -> usize {
    crate::game::extremum::least(
        (items.iter()).filter_map(|item| item.play.map(|(depth, _)| depth)),
    )
    .unwrap_or(0)
}

/// CR 733.2a: the plays and answers of a confirmed period, as an offer carries them to its take.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ConfirmedPeriod {
    items: Vec<PeriodItem>,
    /// How far past its step the period runs before it comes round again.
    #[serde(default)]
    reach: PeriodReach,
    /// The least stack height the period reaches, beneath which the entries stand through it.
    #[serde(default)]
    standing_depth: usize,
    /// CR 733.2a: the game choices the first replayed cycle's prompts were answered with, which a
    /// recorded take performs.
    #[serde(default)]
    choices: Vec<PinnedDecision>,
    /// Which authority counted the period's offer.
    #[serde(default, skip_serializing_if = "CountedBy::is_threshold")]
    counted_by: CountedBy,
    /// How one repetition is performed; `None` when no plays were read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    performance: Option<PeriodPerformance>,
    /// CR 733.2a: how far each declaration the offer published reaches when performed from the
    /// offer frame, and on a proposal the declaration it was made with when that pins a defender
    /// ([`ConfirmedPeriod::admitting_declared`]); empty on an offer that published no performed
    /// declaration.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) performed: Vec<PerformedReach>,
    /// CR 733.2a: how far the recorded answers reach when performed, on an offer that publishes
    /// no declaration.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) recorded: Option<PerformedReach>,
    /// CR 705.1 + CR 706.1: whether a take keeps a coin flip or die roll its performance draws, as
    /// the replay that certified the period did.
    #[serde(default, skip_serializing_if = "Outcomes::is_refused")]
    outcomes: Outcomes,
    /// CR 733.2a + CR 733.2b: what submitted answers to the offer have already performed, read
    /// beside the offer's own records so a resubmitted answer performs nothing. Never serialized:
    /// `state_revision`, which keys them, is not either.
    #[serde(skip)]
    pub(crate) receipts: AnswerReceipts,
    /// CR 733.2a: every seat's standing answers as the confirming frame held them.
    #[serde(default)]
    pub(crate) standing: StandingAnswers,
    /// CR 401.2 + CR 733.2a: on a period whose departures the certificate certifies, the keys it
    /// relieves; a take holds each live repetition to the holder's-view replay of it. `None`
    /// relieves no key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    judged: Option<Vec<FiredTrigger>>,
    /// CR 733.2a + CR 733.1b: the first repetition, counted from the offer (1 is its first), that
    /// the offer's statement does not describe; `None` when it describes every repetition.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) stated_until: Option<u32>,
    /// CR 733.2a: the seats in the game on the board the offer was made on.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub(crate) seats: BTreeSet<PlayerId>,
    /// CR 701.23a: on a period whose holder searches their own library, what each repetition
    /// finds there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) searched: Option<SearchedLibrary>,
    #[serde(default, skip_serializing_if = "SuggestedCount::is_reached")]
    pub(crate) suggested: SuggestedCount,
}

/// CR 733.2a: whether the ask reached the count it suggests, or its work ended short of it, so that
/// the take is what finds where its proposer must stop.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum SuggestedCount {
    #[default]
    Reached,
    Unreached,
}

impl SuggestedCount {
    /// As an ask that reached its count, `reached` apart from what it left to the take, leaves it.
    fn of(reached: bool) -> Self {
        if reached && !left_to_take() {
            Self::Reached
        } else {
            Self::Unreached
        }
    }

    pub(crate) fn is_reached(&self) -> bool {
        *self == Self::Reached
    }
}

/// CR 701.23a: the library a period's holder searches and how many cards of each name one
/// repetition finds in it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct SearchedLibrary {
    pub(crate) owner: PlayerId,
    pub(crate) per_repetition: BTreeMap<String, u32>,
}

/// CR 733.2a: the standing answers a period's prompts read before any choice surfaces, each
/// seat's, as the confirming frame held them. A performance answers from these, never from the
/// live stores a window may change.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct StandingAnswers {
    /// CR 603.5: remembered answers to optional triggers.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    may_triggers: Vec<MayTriggerAutoChoiceRecord>,
    /// CR 616.1: remembered choices among replacement effects.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    replacements: Vec<ReplacementAutoChoiceRecord>,
    /// CR 603.3b: saved trigger orders, the persistent templates; a batch's ephemeral marker is
    /// the take's own.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    trigger_orders: Vec<DecisionTemplate>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    yields: Vec<PriorityYield>,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    #[serde(serialize_with = "crate::types::deterministic_serde::hash_map")]
    phase_stops: HashMap<PlayerId, Vec<PhaseStop>>,
    /// The seats a `SayPhrase` cost is payable for.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    un_enabled: Vec<PlayerId>,
}

impl StandingAnswers {
    pub(crate) fn of(state: &GameState) -> Self {
        Self {
            may_triggers: state.may_trigger_auto_choices.clone(),
            replacements: state.replacement_auto_choices.clone(),
            trigger_orders: state
                .decision_templates
                .iter()
                .filter(|template| template.key.is_persistent())
                .cloned()
                .collect(),
            yields: state.priority_yields.clone(),
            phase_stops: state.phase_stops.clone(),
            un_enabled: state.un_actions.enabled_players.clone(),
        }
    }

    /// CR 733.2a + CR 733.2c: `frame` answers as the certificate does: its standing stores
    /// become the certificate's, and its standing passes are withheld (CR 733.1: the period's
    /// own passes are the ones confirmed).
    pub(crate) fn answer_frame(&self, frame: &mut GameState) {
        frame.may_trigger_auto_choices = self.may_triggers.clone();
        frame.replacement_auto_choices = self.replacements.clone();
        let held = frame
            .decision_templates
            .iter()
            .filter(|template| template.key.is_persistent());
        if !held.eq(&self.trigger_orders) {
            frame
                .decision_templates
                .retain(|template| !template.key.is_persistent());
            frame
                .decision_templates
                .extend(self.trigger_orders.iter().cloned());
        }
        frame.priority_yields = self.yields.clone();
        frame.phase_stops = self.phase_stops.clone();
        frame.un_actions.enabled_players = self.un_enabled.clone();
        crate::game::priority::clear_pass_automation_for_probe(frame);
    }

    /// CR 733.2a + CR 733.2c: `perform` run on the live `state` answered as [`Self::answer_frame`]
    /// answers, returning the repetitions it delivered. Afterwards each seat's slot the window
    /// changed keeps the window's value and every other slot what the performance left; the
    /// withheld sessions stay withheld, each seat's passing mode is given back, and each living
    /// seat's interruption latch is the one a repetition of `period` leaves (CR 117.3d), or the
    /// one it held when the take delivered none.
    pub(crate) fn answer_live(
        &self,
        state: &mut GameState,
        period: &ConfirmedPeriod,
        holder: PlayerId,
        declared: Option<&DecisionTemplate>,
        perform: impl FnOnce(&mut GameState) -> Result<u32, EngineError>,
    ) -> Result<u32, EngineError> {
        let window = Self::of(state);
        let modes = state.priority_passing_modes.clone();
        let interrupted = state.priority_passing_interrupted.clone();
        self.answer_frame(state);
        let repeated =
            Self::interruptions_after(period, state, &modes, &interrupted, holder, declared);
        let performed = perform(state);
        self.keep_window_changes(&window, state);
        state.priority_passing_modes = modes;
        let latched = match (repeated, &performed) {
            (Some(latched), Ok(delivered)) if *delivered > 0 => latched,
            _ => interrupted,
        };
        let left: BTreeSet<PlayerId> = state
            .players
            .iter()
            .filter(|player| player.is_eliminated)
            .map(|player| player.id)
            .collect();
        state.priority_passing_interrupted = latched.difference(&left).copied().collect();
        performed
    }

    /// CR 117.3d + CR 733.2c: each seat's interruption latch as one repetition of `period`,
    /// performed on a clone of the `answered` frame with the seats' `modes` and `interrupted` put
    /// back, leaves it; `None` when no seat holds `AutoPass` or the repetition does not come
    /// round.
    fn interruptions_after(
        period: &ConfirmedPeriod,
        answered: &GameState,
        modes: &HashMap<PlayerId, PriorityPassingMode>,
        interrupted: &BTreeSet<PlayerId>,
        holder: PlayerId,
        declared: Option<&DecisionTemplate>,
    ) -> Option<BTreeSet<PlayerId>> {
        if !modes
            .values()
            .any(|mode| *mode == PriorityPassingMode::AutoPass)
        {
            return None;
        }
        let _probe = SimulationProbeGuard::enter();
        let mut work = answered.clone();
        work.priority_passing_modes = modes.clone();
        work.priority_passing_interrupted = interrupted.clone();
        crate::game::engine::reseed_take(&mut work, holder);
        let run = TakeRun::of(&work, period, holder, None, None);
        let _take = crate::game::engine_casting::ConfirmedTakeGuard::enter();
        let end = perform_cycle(
            &mut work,
            period,
            &run,
            declared.map(|template| (template, 0)),
            &mut Vec::new(),
        );
        matches!(end, CycleEnd::CameRound).then_some(work.priority_passing_interrupted)
    }

    /// Each seat's slot whose `window` value differs from this certificate's takes the
    /// `window` value back.
    fn keep_window_changes(&self, window: &Self, state: &mut GameState) {
        keep_seat_entries(
            &mut state.may_trigger_auto_choices,
            &window.may_triggers,
            &self.may_triggers,
            |record| record.selector.player(),
        );
        keep_seat_entries(
            &mut state.replacement_auto_choices,
            &window.replacements,
            &self.replacements,
            |record| record.key.player,
        );
        let mut orders: Vec<DecisionTemplate> = state
            .decision_templates
            .iter()
            .filter(|template| template.key.is_persistent())
            .cloned()
            .collect();
        keep_seat_entries(
            &mut orders,
            &window.trigger_orders,
            &self.trigger_orders,
            |template| template.owner,
        );
        let held = state
            .decision_templates
            .iter()
            .filter(|template| template.key.is_persistent());
        if !held.eq(&orders) {
            state
                .decision_templates
                .retain(|template| !template.key.is_persistent());
            state.decision_templates.extend(orders);
        }
        keep_seat_entries(
            &mut state.priority_yields,
            &window.yields,
            &self.yields,
            |held| held.player,
        );
        keep_seat_slots(
            &mut state.phase_stops,
            &window.phase_stops,
            &self.phase_stops,
        );
        keep_seat_entries(
            &mut state.un_actions.enabled_players,
            &window.un_enabled,
            &self.un_enabled,
            |seat| *seat,
        );
    }
}

/// Each seat whose entries in `window` differ from those in `certified` gets `window`'s entries
/// in `now` in place of its own.
fn keep_seat_entries<T: Clone + PartialEq>(
    now: &mut Vec<T>,
    window: &[T],
    certified: &[T],
    seat: impl Fn(&T) -> PlayerId,
) {
    let of = |entries: &[T], player: PlayerId| -> Vec<T> {
        entries
            .iter()
            .filter(|entry| seat(entry) == player)
            .cloned()
            .collect()
    };
    let seats: BTreeSet<PlayerId> = window.iter().chain(certified).map(&seat).collect();
    for player in seats {
        let changed = of(window, player);
        if changed != of(certified, player) {
            now.retain(|entry| seat(entry) != player);
            now.extend(changed);
        }
    }
}

/// Each seat whose slot in `window` differs from its slot in `certified` gets `window`'s slot in
/// `now`.
fn keep_seat_slots<V: Clone + PartialEq>(
    now: &mut HashMap<PlayerId, V>,
    window: &HashMap<PlayerId, V>,
    certified: &HashMap<PlayerId, V>,
) {
    for player in window.keys().chain(certified.keys()) {
        if window.get(player) != certified.get(player) {
            match window.get(player) {
                Some(slot) => now.insert(*player, slot.clone()),
                None => now.remove(player),
            };
        }
    }
}

/// CR 733.2a + CR 733.2b: the performances submitted answers to one offer made.
#[derive(Debug, Clone, Default)]
pub(crate) struct AnswerReceipts {
    /// The `state_revision` they were taken at, carried only to a revision of the same position.
    /// CR 104.3a: the board can change while the window is open, and at any other revision they
    /// say nothing.
    revision: u64,
    /// Declarations the offer did not publish, each performed from the offer frame to its count.
    declared: Vec<PerformedReach>,
    /// Repetitions the offer's declarations spent, summed; no revision change resets it.
    declared_spent: u32,
    /// CR 733.2b: per responder, the forward performances every place they name is read from.
    shortened: Vec<ShortenRuns>,
}

/// CR 733.2b + CR 401.2: a responder's two performances of the take: on the game, which a take
/// adopts, and on the game with only what neither the responder nor the proposer can see
/// blanked, which decides each place's verdict.
#[derive(Debug, Clone)]
pub(crate) struct ShortenRuns {
    pub(crate) live: ShortenRun,
    pub(crate) verdict: ShortenRun,
}

/// Which of a responder's [`ShortenRuns`] an ask extends.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum ShortenBoard {
    Live,
    Verdict,
}

impl ShortenRuns {
    pub(crate) fn on(&self, board: ShortenBoard) -> &ShortenRun {
        match board {
            ShortenBoard::Live => &self.live,
            ShortenBoard::Verdict => &self.verdict,
        }
    }
}

/// CR 733.2b + CR 733.2c: a take to place `p` is the first `p` repetitions of a longer take, so one
/// performance, extended only as far as the furthest place asked, decides every place `seat` names
/// whose frame it materialized; a place inside a stretch it applied in closed form is decided from
/// that stretch's start. It retains one state per frontier and per stretch, and only the one
/// frontier that can be taken also holds the frame its performance began on and its record.
#[derive(Debug, Clone)]
pub(crate) struct ShortenRun {
    pub(crate) seat: PlayerId,
    /// Per place decided: true when the take there left `seat` no game choice other than passing.
    pub(crate) refused: std::collections::BTreeMap<u32, bool>,
    /// The stretches a forward performance applied in closed form.
    pub(crate) stretches: Vec<Stretch>,
    pub(crate) next: RunNext,
}

/// A stretch a [`ShortenRun`] applied in closed form, from `start.place` to `to`.
#[derive(Debug, Clone)]
pub(crate) struct Stretch {
    pub(crate) to: u32,
    pub(crate) start: std::sync::Arc<RunFrontier>,
}

impl Stretch {
    fn holds(&self, place: u32) -> bool {
        self.start.place < place && place < self.to
    }
}

/// Where an ask of a [`ShortenRun`] resumes.
pub(crate) enum Resume<'r> {
    Start,
    Frontier(&'r RunFrontier),
    /// A place inside this stretch is performed from its start.
    Stretch(&'r Stretch),
    Stopped,
}

/// Where a [`ShortenRun`] goes on from.
#[derive(Debug, Clone)]
pub(crate) enum RunNext {
    /// Nothing performed yet.
    Start,
    /// The state after the last place reached, and the orders the run applied so far.
    From(std::sync::Arc<RunFrontier>),
    /// A repetition did not come round, so no later place is reached.
    Stopped,
}

#[derive(Clone)]
pub(crate) struct RunFrontier {
    pub(crate) state: GameState,
    pub(crate) related: Vec<Vec<OrderKey>>,
    pub(crate) payments: Option<std::sync::Arc<Payments>>,
    /// The run's first re-answered repetition before `place` ([`TakeRun::first_reanswer`]).
    pub(crate) first_reanswer: Option<u32>,
    /// The place `state` is the frame after.
    pub(crate) place: u32,
    /// CR 733.2c: the frame the run's one performance from its start began on, and that
    /// performance's record, when it came round at `place` with no seat leaving.
    pub(crate) take: Option<(GameState, Vec<GameEvent>)>,
}

/// A frontier is a whole game state; printing it would bury every state that holds one.
impl std::fmt::Debug for RunFrontier {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("RunFrontier")
    }
}

impl ShortenRun {
    pub(crate) fn new(seat: PlayerId) -> Self {
        Self {
            seat,
            refused: std::collections::BTreeMap::new(),
            stretches: Vec::new(),
            next: RunNext::Start,
        }
    }

    /// The verdict at `place`, once the run has decided it; a place past a stopped run and
    /// outside every stretch is never reached, so it is admitted.
    pub(crate) fn refused_at(&self, place: u32) -> Option<bool> {
        if let Some(refused) = self.refused.get(&place) {
            return Some(*refused);
        }
        if self.stretches.iter().any(|stretch| stretch.holds(place)) {
            return None;
        }
        matches!(self.next, RunNext::Stopped).then_some(false)
    }

    /// Where an ask at `place` resumes: the stretch holding it, else the run's frontier.
    pub(crate) fn resume(&self, place: u32) -> Resume<'_> {
        if let Some(stretch) = self.stretches.iter().find(|stretch| stretch.holds(place)) {
            return Resume::Stretch(stretch);
        }
        match &self.next {
            RunNext::Start => Resume::Start,
            RunNext::From(frontier) => Resume::Frontier(frontier),
            RunNext::Stopped => Resume::Stopped,
        }
    }

    /// The stretch holding `start.place` resumes from `start` instead, or is gone when no place
    /// is left inside it.
    pub(crate) fn split_stretch(&mut self, start: std::sync::Arc<RunFrontier>) {
        let place = start.place;
        if let Some(index) = self.stretches.iter().position(|s| s.holds(place)) {
            if place + 1 == self.stretches[index].to {
                self.stretches.remove(index);
            } else {
                self.stretches[index].start = start;
            }
        }
    }

    /// Drops every verdict and stretch at or past `stop`, the first repetition no take commits.
    pub(crate) fn keep_below(&mut self, stop: u32) {
        self.refused.split_off(&stop);
        self.stretches.retain(|stretch| stretch.to < stop);
    }

    /// CR 733.2c: the frame and record a take of `n` from `take_start` reaches, when the run's
    /// frontier is its one performance from its start, at `n`, begun on a frame equal to it.
    pub(crate) fn take_to(
        &self,
        n: u32,
        take_start: &GameState,
    ) -> Option<(&GameState, &[GameEvent])> {
        let RunNext::From(frontier) = &self.next else {
            return None;
        };
        let (start, record) = frontier.take.as_ref().filter(|_| frontier.place == n)?;
        crate::analysis::repetition_delta::repetition_states_equal(start, take_start)
            .then_some((&frontier.state, record.as_slice()))
    }
}

/// CR 733.2a: a receipt memoises a take over the position it was taken on and is no part of that
/// position, so, like `LifeTotalReading`, it never makes two otherwise equal states differ.
/// Under `RenderingStrict` it compares by rendering: its `RunFrontier` has no `PartialEq`.
impl PartialEq for AnswerReceipts {
    fn eq(&self, other: &Self) -> bool {
        !crate::types::mana::rendering_strict()
            || crate::analysis::repetition_delta::rendered_eq(self, other)
    }
}

impl AnswerReceipts {
    fn at(&self, revision: u64) -> Option<&Self> {
        (self.revision == revision).then_some(self)
    }

    fn at_mut(&mut self, revision: u64) -> &mut Self {
        if self.revision != revision {
            *self = Self {
                revision,
                declared_spent: self.declared_spent,
                ..Self::default()
            };
        }
        self
    }

    /// Whether receipts were taken at `revision`.
    pub(crate) fn held_at(&self, revision: u64) -> bool {
        self.at(revision)
            .is_some_and(|r| !r.declared.is_empty() || !r.shortened.is_empty())
    }

    /// Moves the receipts taken at `from` to `to`, a later revision of the same position.
    pub(crate) fn carry(&mut self, from: u64, to: u64) {
        if self.revision == from {
            self.revision = to;
        }
    }

    pub(crate) fn record_declared(&mut self, revision: u64, record: PerformedReach) {
        let receipts = self.at_mut(revision);
        // A performance stops in the repetition after the last one its proposer survives.
        receipts.declared_spent = receipts
            .declared_spent
            .saturating_add(record.reach.saturating_add(1));
        receipts.declared.push(record);
    }

    /// IMPLEMENTATION BUDGET BOUND (see `MAX_SHORTCUT_CYCLES`): whether the declarations
    /// the offer performed spent its repetitions.
    pub(crate) fn declare_budget_spent(&self) -> bool {
        self.declared_spent >= crate::game::engine::MAX_SHORTCUT_CYCLES
    }

    /// `seat`'s runs at `revision`, if they were performed there.
    pub(crate) fn shorten_runs(&self, revision: u64, seat: PlayerId) -> Option<&ShortenRuns> {
        self.at(revision)?
            .shortened
            .iter()
            .find(|runs| runs.live.seat == seat)
    }

    /// `seat`'s run on the game at `revision`, if one was performed there.
    pub(crate) fn shorten_run(&self, revision: u64, seat: PlayerId) -> Option<&ShortenRun> {
        Some(&self.shorten_runs(revision, seat)?.live)
    }

    pub(crate) fn shorten_refused(
        &self,
        revision: u64,
        seat: PlayerId,
        place: u32,
    ) -> Option<bool> {
        self.shorten_runs(revision, seat)?.verdict.refused_at(place)
    }

    pub(crate) fn record_shorten_run(&mut self, revision: u64, runs: ShortenRuns) {
        let held_runs = &mut self.at_mut(revision).shortened;
        match held_runs
            .iter_mut()
            .find(|held| held.live.seat == runs.live.seat)
        {
            Some(held) => *held = runs,
            None => held_runs.push(runs),
        }
    }
}

/// CR 733.2a: one declaration performed forward from an offer frame, repetition by repetition.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct PerformedReach {
    /// The performed declaration's pins, which key the record.
    pub(crate) decisions: Vec<PinnedDecision>,
    /// The repetitions its proposer is still in the game after.
    pub(crate) reach: u32,
    /// CR 104.2a: the win and the proposer, when the performance ended the game with it winning.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) ending: Option<(WinKind, PlayerId)>,
    /// CR 800.4a: the seats that left in each repetition it performed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) departures: Vec<PredictedDeparture>,
}

/// CR 605.3a + CR 605.3b: whether a period's repetition is made only of mana abilities, which its
/// player may activate while paying a cost (CR 601.2g) and which resolve without the stack.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PeriodPerformance {
    /// Every play is a mana ability and nothing resolves from the stack.
    ManaAbilitiesOnly,
    /// A play is a spell or a non-mana ability, or a triggered ability resolves, which waits for
    /// priority (CR 603.3), so no cost's payment performs it.
    UsesTheStack,
}

impl PeriodPerformance {
    fn of(body: &[TraceEntry]) -> Self {
        let uses_the_stack = body.iter().any(|entry| match &entry.kind {
            EntryKind::Play { locus, .. } => match locus {
                PlayLocus::Mana(..) => false,
                PlayLocus::Cast(_) | PlayLocus::Activate(..) | PlayLocus::Unread => true,
            },
            EntryKind::Resolution { .. } => true,
            EntryKind::Answer { .. } | EntryKind::Remembered { .. } => false,
        });
        if uses_the_stack {
            Self::UsesTheStack
        } else {
            Self::ManaAbilitiesOnly
        }
    }
}

/// CR 118.3 + CR 701.17a: the first play of `body` whose activation cost, read on `frame`, moves
/// a card to or from a library; a spell has no such cost.
fn library_cost_play(body: &[TraceEntry], frame: &GameState) -> Option<PlayLocus> {
    body.iter().find_map(|entry| {
        let EntryKind::Play { locus, .. } = &entry.kind else {
            return None;
        };
        let (PlayLocus::Activate(id, index) | PlayLocus::Mana(id, Some(index))) = *locus else {
            return None;
        };
        frame
            .objects
            .get(&id)?
            .abilities
            .get(index)?
            .cost
            .as_ref()
            .is_some_and(|cost| cost.moves_card_to_or_from_library())
            .then_some(*locus)
    })
}

/// CR 733.2a: which authority states the count of a confirmed period's offer; its take answers to
/// the same one.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum CountedBy {
    /// The threshold authority, by arithmetic over one certified period; a period that repeats
    /// without bound has no count.
    #[default]
    Threshold,
    /// The counting replay, by performing the period. Boxed because the offer rides inline in
    /// `GameState`, whose stack budget `types/game_state_size.rs` bounds.
    Replay(Box<Replayed>),
}

/// CR 733.2a: what the counting replay recorded of the repetitions it counted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Replayed {
    /// The seats that left the game in each repetition it performed, the one that ended the count
    /// included.
    departures: Vec<PredictedDeparture>,
    /// The holder's library after each repetition counted, from the first, while the
    /// count recorded every one.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    libraries: Vec<u32>,
}

impl CountedBy {
    fn is_threshold(&self) -> bool {
        *self == CountedBy::Threshold
    }
}

// `GameAction` derives no `Eq`, and no value an action carries is floating-point.
impl Eq for ConfirmedPeriod {}

impl ConfirmedPeriod {
    /// CR 405.5: the least stack depth the period makes a play at.
    pub(crate) fn floor(&self) -> usize {
        floor_of(&self.items)
    }

    /// CR 733.2a: `proposer`'s recorded answers that answer the prompt `state` holds, each naming
    /// the objects `state` holds for it.
    pub(crate) fn proposer_answers<'a>(
        &'a self,
        proposer: PlayerId,
        state: &'a GameState,
    ) -> impl Iterator<Item = GameAction> + 'a {
        (self.items.iter())
            .filter(move |item| {
                item.seat == proposer && item.play.is_none() && item.answers_prompt(state)
            })
            .map(move |item| rebound(item, state))
    }

    /// Whether no period was confirmed; a confirmed period of passes alone has no items.
    pub fn is_empty(&self) -> bool {
        self.items.is_empty() && self.performance.is_none()
    }

    /// CR 733.2a: how far `decisions` reaches performed from the offer frame, when the offer or a
    /// submitted answer at `revision` already performed it.
    pub(crate) fn declared_reach(
        &self,
        decisions: &[PinnedDecision],
        revision: u64,
    ) -> Option<u32> {
        self.performed
            .iter()
            .chain(
                self.receipts
                    .at(revision)
                    .into_iter()
                    .flat_map(|r| &r.declared),
            )
            .find(|record| record.decisions == decisions)
            .map(|record| record.reach)
    }

    /// CR 733.2a: this period with the record of `declared`'s performance from the offer frame,
    /// which a submitted answer at `revision` left in the receipts, added to `performed` when
    /// `declared` pins a defender and no record there holds its decisions, so a take of it is
    /// bounded by what it reaches. It reads the receipts and changes neither them nor the declare
    /// budget.
    pub(crate) fn admitting_declared(
        &self,
        declared: &DecisionTemplate,
        revision: u64,
    ) -> ConfirmedPeriod {
        let mut period = self.clone();
        // CR 508.1b + CR 115.1: a defender is announced, not targeted, so the per-repetition
        // charges a take re-derives under the published declaration hold no slot for it; every
        // other declaration keeps that re-derivation.
        let defends = declared
            .decisions
            .iter()
            .any(|pin| pin.slot().point == ChoicePoint::AttackTarget);
        let held = |record: &&PerformedReach| record.decisions == declared.decisions;
        if defends && !self.performed.iter().any(|record| held(&record)) {
            period.performed.extend(
                (self.receipts.at(revision).into_iter())
                    .flat_map(|receipts| &receipts.declared)
                    .find(held)
                    .cloned(),
            );
        }
        period
    }

    pub fn choices(&self) -> &[PinnedDecision] {
        &self.choices
    }

    pub fn performance(&self) -> Option<PeriodPerformance> {
        self.performance
    }

    /// CR 733.2a: the answers a take of this period performs, which a declaration must agree
    /// with; `None` when no period was confirmed.
    pub fn recorded_answers(&self) -> Option<&[PinnedDecision]> {
        (!self.is_empty()).then_some(self.choices.as_slice())
    }

    /// CR 733.2a: the departures the counting replay saw, for a period it counted; `None` for a
    /// period it did not count.
    pub(crate) fn replayed_departures(&self) -> Option<&[PredictedDeparture]> {
        match &self.counted_by {
            CountedBy::Threshold => None,
            CountedBy::Replay(replayed) => Some(&replayed.departures),
        }
    }

    /// CR 121.4 + CR 733.2a: the cards its holder's library held after repetition `repetition` (1
    /// is the offer's first) of the counting replay's count from the offer frame; `None` for a
    /// period the replay did not count or a repetition its record does not reach.
    pub(crate) fn replayed_library(&self, repetition: u32) -> Option<u32> {
        match &self.counted_by {
            CountedBy::Threshold => None,
            CountedBy::Replay(replayed) => repetition
                .checked_sub(1)
                .and_then(|i| replayed.libraries.get(i as usize))
                .copied(),
        }
    }
}

/// A confirmed period: what it replays, the replay's last frame pair, and the sign check's
/// delta.
#[derive(Debug, Clone)]
pub(crate) struct Confirmation {
    pub(crate) period: ConfirmedPeriod,
    pub(crate) frames: Box<[GameState; 2]>,
    pub(crate) delta: ResourceVector,
    /// What each repetition adds to the one before: on the unbounded road, the second replayed
    /// repetition's `delta` less the first's; zero on every other road.
    pub(crate) growth: ResourceVector,
    pub(crate) departure: Option<CertifiedInstructedDeparture>,
    /// The printed identity of each triggered ability the first replayed cycle resolved, in order.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) performed: Vec<String>,
    /// CR 733.2a: the offer at its stated count — a loss period's as the threshold authority
    /// measured it on the replayed frames (CR 704.5a), or a spend period's as the counting replay
    /// performed it; `None` on the unbounded road.
    pub(crate) bounded: Option<BoundedOfferParts>,
    /// CR 707.2: the object law of a self-multiplying period's certified delta, which bounds its
    /// offer; `None` for every other period.
    pub(crate) multiplying: Option<crate::analysis::repetition_delta::ObjectLaw>,
    /// The repetitions, up to the shortcut budget, the confirmed frame can represent
    /// (`analysis::headroom`); `None` when the whole budget fits. An engine limit, so the
    /// unbounded road's offer states no more than this; a bounded offer already did, and a counted
    /// one performed only what fit.
    pub(crate) representable: Option<u32>,
    /// CR 733.2a: the first compared repetition, on every road.
    pub(crate) stated: StatedRepetition,
}

/// CR 733.2a: one repetition of a confirmed period, `before → after`, with the sources it carried
/// out, measured only for an offer being installed.
#[derive(Debug, Clone)]
pub(crate) struct StatedRepetition {
    before: GameState,
    after: GameState,
    /// The repetition after `after`, kept only where the unbounded signature reads its growth.
    next: Option<GameState>,
    sources: SourceScan,
    holder: PlayerId,
}

impl StatedRepetition {
    /// CR 733.2a: the unbounded road's per-repetition signature, read against `frame`.
    pub(crate) fn signature(
        &self,
        frame: &GameState,
    ) -> crate::analysis::resource::PeriodSignature {
        crate::analysis::resource::PeriodSignature {
            period: period_signature(
                frame,
                [&self.before, &self.after],
                self.next.as_ref().map(|next| [&self.after, next]),
                self.holder,
            ),
            scope: crate::analysis::resource::SignatureScope::Unbounded,
        }
    }

    /// CR 733.2a: what this repetition names among `frame`'s objects, keeping what it moves only
    /// under a signature of one counted repetition, the one offer whose net change reads it.
    pub(crate) fn objects(
        &self,
        frame: &GameState,
        signature: Option<&crate::analysis::resource::PeriodSignature>,
    ) -> crate::analysis::resource::PeriodObjects {
        use crate::analysis::resource::SignatureScope;
        let mut objects = crate::analysis::resource::PeriodObjects::published(
            frame,
            &self.sources.first(),
            &self.before,
            &self.after,
            self.holder,
        );
        objects.delta = match signature.map(|signature| signature.scope) {
            Some(SignatureScope::OneRepetition) => Some(Box::new(period_signature(
                frame,
                [&self.before, &self.after],
                None,
                self.holder,
            ))),
            Some(SignatureScope::EveryRepetition | SignatureScope::Unbounded) | None => None,
        };
        objects
    }
}

impl Confirmation {
    /// CR 733.2a: this confirmation carrying `frame`'s standing answers, which the period's
    /// replays met.
    fn answered_by(mut self, frame: &GameState) -> Self {
        self.period.standing = StandingAnswers::of(frame);
        self.period.seats = seats(frame);
        self
    }
}

/// The certificate, schema and declaration a bounded offer publishes, and the winner its
/// published declaration's performance ended the game with.
#[derive(Debug, Clone)]
pub(crate) struct BoundedOfferParts {
    pub(crate) certificate: LoopCertificate,
    pub(crate) schema: ShortcutDecisionSchema,
    pub(crate) declaration: Option<DecisionTemplate>,
    pub(crate) predicted_winner: Option<PlayerId>,
    /// The witness built with the other parking, performed beside the suggestion.
    pub(crate) other_suggestion: Option<DecisionTemplate>,
}

/// The refusal of a span whose optional choices are not `holder`'s alone: more than one seat's
/// is a fragmented loop (CR 733.3), and one other seat's is that seat's period.
fn seat_refusal(body: &[TraceEntry], holder: PlayerId) -> Option<OfferRefusal> {
    let mut seats: Vec<PlayerId> = body
        .iter()
        .filter(|entry| optional_choice(entry))
        .map(|entry| entry.seat)
        .collect();
    seats.sort_unstable();
    seats.dedup();
    match seats[..] {
        [] => None,
        [seat] if seat == holder => None,
        [seat] => Some(OfferRefusal::ForeignSeat { seat }),
        _ => Some(OfferRefusal::Fragmented { seats }),
    }
}

/// Whether `entry` is its seat's optional choice.
fn optional_choice(entry: &TraceEntry) -> bool {
    match &entry.kind {
        // CR 117.1a + CR 117.1b: casting a spell or activating an ability is optional.
        EntryKind::Play { .. } => true,
        EntryKind::Answer { optional, .. } => *optional == AnswerOptionality::Optional,
        // CR 603.5: a stored preference's answer is still its seat's optional choice.
        EntryKind::Remembered { .. } => true,
        EntryKind::Resolution { .. } => false,
    }
}

/// The span's plays and answers as `frame` replays them, rotated to begin at the trace's current
/// position, and its stamped stored answers; priority passes are left to the replay (CR 117.4).
fn period_items(
    entries: &im::Vector<TraceEntry>,
    span: NamedSpan,
    frame: &GameState,
) -> PeriodRead {
    let mut standing = Vec::new();
    let len = span.end - span.start;
    let rotation = if span.end < entries.len() {
        (entries.len() - span.start) % len
    } else {
        0
    };
    let per_repetition = entries
        .get(span.end)
        .map_or(frame.next_object_id, |entry| entry.next_object_id)
        .saturating_sub(entries[span.start].next_object_id);
    let items = (span.start + rotation..span.end)
        .chain(span.start..span.start + rotation)
        .filter_map(|at| {
            let entry = &entries[at];
            // CR 111.7 + CR 111.1: a play whose token source the period made again is the play
            // one period later, made from that token, which the period minted before it.
            if let (
                EntryKind::Play {
                    action,
                    locus: PlayLocus::Mana(spent, _),
                    ..
                },
                Some(source_id),
            ) = (&entry.kind, play_trace::remade_play_source(frame, span, at))
            {
                let minted = frame.next_object_id - entries[entries.len() - len].next_object_id;
                let remade = |id: ObjectId| if id == *spent { source_id } else { id };
                return Some(PeriodItem {
                    seat: entry.seat,
                    action: renamed(action, remade, frame),
                    play: Some((entry.depth, entry.prompt)),
                    mandatory_answer: false,
                    next_object_id: entry.next_object_id + minted,
                    minted_since: entry.next_object_id,
                    repetition_since: entry.next_object_id,
                    cost_move: None,
                    point: None,
                    ordered: None,
                    trigger_source: None,
                    top: entry.top.clone(),
                    hidden_read: None,
                    searched_library: None,
                    payments: Payments::default(),
                });
            }
            let minted_since = entries[at.saturating_sub(len)].next_object_id;
            let repetition_since = entry.next_object_id.saturating_sub(per_repetition);
            let (
                action,
                play,
                cost_move,
                mandatory_answer,
                point,
                ordered,
                trigger_source,
                hidden_read,
                searched_library,
            ) = match &entry.kind {
                EntryKind::Play { action, .. } => (
                    action,
                    Some((entry.depth, entry.prompt)),
                    None,
                    false,
                    None,
                    None,
                    None,
                    None,
                    None,
                ),
                EntryKind::Answer {
                    action: GameAction::PassPriority,
                    ..
                } if entry.prompt == PromptClass::Priority => return None,
                EntryKind::Answer {
                    action,
                    cost_move,
                    optional,
                    point,
                    ordered,
                    trigger_source,
                    hidden_read,
                    searched_library,
                    ..
                } => (
                    action,
                    None,
                    cost_move.clone(),
                    *optional == AnswerOptionality::Mandatory,
                    *point,
                    ordered.clone(),
                    *trigger_source,
                    *hidden_read,
                    *searched_library,
                ),
                EntryKind::Remembered {
                    hidden_read: Some(source),
                    ..
                } => {
                    standing.push(StandingRead {
                        source: *source,
                        next_object_id: entry.next_object_id,
                        minted_since,
                        repetition_since,
                    });
                    return None;
                }
                // The certificate's standing answers answer it again (CR 603.5, CR 603.3b).
                EntryKind::Resolution { .. } | EntryKind::Remembered { .. } => return None,
            };
            Some(PeriodItem {
                seat: entry.seat,
                action: action.clone(),
                play,
                mandatory_answer,
                next_object_id: entry.next_object_id,
                minted_since,
                repetition_since,
                cost_move,
                point,
                ordered,
                trigger_source,
                top: entry.top.clone(),
                hidden_read,
                searched_library,
                payments: entry.payments.minted_in(minted_since, repetition_since),
            })
        })
        .collect();
    PeriodRead { items, standing }
}

/// A span's items and the reads of its stamped stored answers, which the replay holds no item for.
struct PeriodRead {
    items: Vec<PeriodItem>,
    standing: Vec<StandingRead>,
}

/// A stored answer that moved a card its asking resolution drew into view: that resolution's
/// source and the counters that rebind it (CR 603.5, CR 401.2).
#[derive(Debug, Clone)]
struct StandingRead {
    source: ObjectId,
    next_object_id: u64,
    minted_since: u64,
    repetition_since: u64,
}

impl StandingRead {
    /// The asking resolution's source, as `replay` names it (CR 400.7).
    fn rebound_source(&self, replay: &GameState) -> ObjectId {
        rebound_minted(
            self.source,
            minted_range(
                self.source,
                replay,
                self.minted_since,
                self.repetition_since,
                self.next_object_id,
            ),
            replay.next_object_id.wrapping_sub(self.next_object_id),
        )
    }
}

/// CR 400.7: the ids a recorded `id` is rebound from: from the repetition's floor when `replay` no
/// longer holds `id`, otherwise from the period's.
fn minted_range(
    id: ObjectId,
    replay: &GameState,
    minted_since: u64,
    repetition_since: u64,
    next_object_id: u64,
) -> std::ops::Range<u64> {
    let since = if replay.objects.contains_key(&id) {
        minted_since
    } else {
        repetition_since.min(minted_since)
    };
    since..next_object_id
}

/// CR 405.2 + CR 405.5: entries are put on top and only the top resolves, so those beneath the
/// least stack height the span reaches stand through its period.
fn period_standing(entries: &im::Vector<TraceEntry>, span: NamedSpan, frame: &GameState) -> usize {
    let end = entries
        .get(span.end)
        .map_or(frame.stack.len(), |entry| entry.depth);
    (span.start..span.end)
        .map(|at| match entries[at].kind {
            EntryKind::Resolution { .. } => entries[at].depth.saturating_sub(1),
            EntryKind::Play { .. } | EntryKind::Answer { .. } | EntryKind::Remembered { .. } => {
                entries[at].depth
            }
        })
        .fold(end, usize::min)
}

/// CR 400.7: the recorded action with each object the period minted before it replaced by the
/// replay's object minted at the same point; every other object is the one recorded.
fn rebound(item: &PeriodItem, replay: &GameState) -> GameAction {
    renamed(&item.action, |id| item.rebound_id(id, replay), replay)
}

/// CR 400.7 + CR 111.7: `id` when outside `minted`; inside it, the object minted `shift` ids later.
pub(crate) fn rebound_minted(id: ObjectId, minted: std::ops::Range<u64>, shift: u64) -> ObjectId {
    if minted.contains(&id.0) {
        ObjectId(id.0.wrapping_add(shift))
    } else {
        id
    }
}

/// `action` with each object it names replaced by the one `map` gives for it. CR 400.7: an
/// incarnation pin whose object is replaced names that object as `state` holds it, and one whose
/// replacement `state` does not hold keeps the object recorded.
fn renamed(
    action: &GameAction,
    map: impl Fn(ObjectId) -> ObjectId,
    state: &GameState,
) -> GameAction {
    use crate::types::actions::{ObjectRefMut, ObjectRefs};
    let mut renamed = action.clone();
    let mut keep_next = false;
    renamed.for_each_object_ref_mut(&mut |object| match object {
        ObjectRefMut::Incarnation(id, epoch) => {
            let mapped = map(id);
            match state.objects.get(&mapped) {
                Some(object) if mapped != id => *epoch = object.incarnation,
                _ => keep_next = mapped != id,
            }
        }
        ObjectRefMut::Id(id) => {
            if !std::mem::take(&mut keep_next) {
                *id = map(*id);
            }
        }
    });
    renamed
}

/// CR 603.2c: one occurrence of a triggered ability, by its source and text.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Occurrence {
    source_name: String,
    description: Option<String>,
}

impl Occurrence {
    fn of(source_name: &str, description: Option<&String>) -> Self {
        Self {
            source_name: source_name.to_owned(),
            description: description.cloned(),
        }
    }
}

/// What a replayed cycle ends on: the trigger occurrence on top, or the kind of entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum TopOfStack {
    Trigger(Occurrence),
    Spell,
    Activated,
    KeywordAction,
    CombatDamage,
}

/// A stack entry's identity: the trigger occurrence it is, or its kind of entry.
pub(crate) fn entry_identity(entry: &StackEntry) -> TopOfStack {
    match &entry.kind {
        StackEntryKind::TriggeredAbility {
            source_name,
            description,
            ..
        } => TopOfStack::Trigger(Occurrence::of(source_name, description.as_ref())),
        StackEntryKind::Spell { .. } => TopOfStack::Spell,
        StackEntryKind::ActivatedAbility { .. } => TopOfStack::Activated,
        StackEntryKind::KeywordAction { .. } => TopOfStack::KeywordAction,
        StackEntryKind::CombatDamage { .. } => TopOfStack::CombatDamage,
    }
}

/// Each entry a replayed cycle resolved, by its identity and CR 603.3b placement.
type CycleLog = Vec<(TopOfStack, Option<play_trace::Placement>)>;

thread_local! {
    static CYCLE_RESOLUTIONS: std::cell::RefCell<Option<CycleLog>> =
        const { std::cell::RefCell::new(None) };
}

/// While held, the replay's resolutions are logged; the enclosing cycle's log is restored on drop.
#[must_use]
struct CycleResolutions(Option<CycleLog>);

impl CycleResolutions {
    fn enter() -> Self {
        CycleResolutions(CYCLE_RESOLUTIONS.with(|log| log.replace(Some(Vec::new()))))
    }
}

impl Drop for CycleResolutions {
    fn drop(&mut self) {
        CYCLE_RESOLUTIONS.with(|log| log.replace(self.0.take()));
    }
}

/// Whether a replayed cycle is logging its resolutions.
pub(crate) fn cycle_resolutions_held() -> bool {
    CYCLE_RESOLUTIONS.with(|log| log.borrow().is_some())
}

/// Logs one resolution of the replayed cycle, while its log is held.
pub(crate) fn note_cycle_resolution(identity: TopOfStack, placed: Option<play_trace::Placement>) {
    CYCLE_RESOLUTIONS.with(|log| {
        if let Some(log) = log.borrow_mut().as_mut() {
            log.push((identity, placed));
        }
    });
}

/// CR 603.3b: whether `state`'s top went onto the stack with the cycle's last resolution of its
/// trigger, so that batch is still resolving.
fn top_is_batched_sibling(state: &GameState) -> bool {
    let Some(top) = top_of_stack(state) else {
        return false;
    };
    let placed = state
        .stack
        .back()
        .and_then(|entry| state.trigger_placements.of(entry.id));
    CYCLE_RESOLUTIONS.with(|log| {
        log.borrow().as_ref().is_some_and(|log| {
            let preceding = log
                .iter()
                .rev()
                .find(|(identity, _)| *identity == top)
                .and_then(|(_, logged)| *logged);
            play_trace::batched_sibling(placed, preceding)
        })
    })
}

fn top_of_stack(state: &GameState) -> Option<TopOfStack> {
    state.stack.back().map(entry_identity)
}

/// CR 603.3a: a trigger a repetition put on the stack, by its controller, its source's name and
/// its effect's kind; no object id, so a source the loop re-creates keys alike each repetition.
/// Two same-named sources with one controller and one effect kind are not told apart.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
struct FiredTrigger {
    controller: PlayerId,
    source: String,
    effect: crate::types::ability::EffectKind,
}

/// What made a trigger fire.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TriggerCause {
    /// CR 603.2 + CR 401.2: a card leaving a library, whose hidden cards decide how often.
    LibraryDeparture,
    Other,
}

impl FiredTrigger {
    /// `entry`'s key on `state` and its cause; `None` for an entry that is no triggered ability.
    fn of(state: &GameState, entry: &StackEntry) -> Option<(Self, TriggerCause)> {
        let StackEntryKind::TriggeredAbility {
            ability,
            trigger_event,
            ..
        } = &entry.kind
        else {
            return None;
        };
        let cause = match trigger_event {
            Some(
                GameEvent::ZoneChanged {
                    from: Some(crate::types::zones::Zone::Library),
                    ..
                }
                | GameEvent::Milled { .. },
            ) => TriggerCause::LibraryDeparture,
            _ => TriggerCause::Other,
        };
        let source = (state.objects.get(&entry.source_id))
            .map(|object| object.name.clone())
            .unwrap_or_default();
        let effect = crate::types::ability::EffectKind::from(&ability.effect);
        Some((
            Self {
                controller: entry.controller,
                source,
                effect,
            },
            cause,
        ))
    }

    /// CR 401.2: the keys whose firings and resolutions the certificate relieves on `frame`: each
    /// relieved writer's counter write and each relieved gain observer's gain.
    fn relieved(certified: &CertifiedInstructedDeparture, frame: &GameState) -> Vec<Self> {
        use crate::types::ability::EffectKind;
        let keyed = |id: &ObjectId, effect: EffectKind| {
            frame.objects.get(id).map(|object| Self {
                controller: object.controller,
                source: object.name.clone(),
                effect,
            })
        };
        (certified.relieved_writes.keys())
            .filter_map(|id| keyed(id, EffectKind::PutCounter))
            .chain(
                (certified.relieved_gain_observers.iter())
                    .filter_map(|id| keyed(id, EffectKind::GainLife)),
            )
            .collect()
    }
}

/// CR 119.3 + CR 122.1: a repetition's net change on the axes an offer publishes, zero entries
/// dropped.
#[derive(Debug, Clone, Default, PartialEq)]
struct Motion {
    life: std::collections::BTreeMap<PlayerId, i64>,
    poison: std::collections::BTreeMap<PlayerId, i64>,
    energy: std::collections::BTreeMap<PlayerId, i64>,
    counters: std::collections::BTreeMap<(CounterClass, ObjectClass), i64>,
}

impl Motion {
    fn between(before: &ResourceVector, after: &ResourceVector) -> Self {
        Self::of(ResourceVector::delta(before, after))
    }

    fn of(delta: ResourceVector) -> Self {
        let mut motion = Self::default();
        motion.add(
            &Self {
                life: delta.life,
                poison: delta.poison,
                energy: delta.energy,
                counters: delta.counters,
            },
            1,
        );
        motion
    }

    /// `self` plus `sign` times `other`.
    fn add(&mut self, other: &Self, sign: i64) {
        fn add<K: Ord + Copy>(
            into: &mut std::collections::BTreeMap<K, i64>,
            other: &std::collections::BTreeMap<K, i64>,
            sign: i64,
        ) {
            for (&key, &value) in other {
                *into.entry(key).or_insert(0) += sign * value;
            }
            into.retain(|_, value| *value != 0);
        }
        add(&mut self.life, &other.life, sign);
        add(&mut self.poison, &other.poison, sign);
        add(&mut self.energy, &other.energy, sign);
        add(&mut self.counters, &other.counters, sign);
    }

    /// A stated motion as it can move from `start`: the engine holds a life total at the `i32`
    /// bound, so each seat's life moves only as far as that bound.
    fn held_from(mut self, start: &ResourceVector) -> Self {
        self.life = std::mem::take(&mut self.life)
            .into_iter()
            .filter_map(|(seat, moved)| {
                let from = start.life.get(&seat).copied().unwrap_or(0);
                let held = (from + moved).clamp(i64::from(i32::MIN), i64::from(i32::MAX)) - from;
                (held != 0).then_some((seat, held))
            })
            .collect();
        self
    }

    /// The motion without `seat`'s life, and that life.
    fn without_life(mut self, seat: PlayerId) -> (Self, i64) {
        let life = self.life.remove(&seat).unwrap_or(0);
        (self, life)
    }

    /// CR 601.2c + CR 115.2 + CR 800.4a: the motion as a take's repetition is held to it: the life
    /// of `victims` summed into one total, since a declaration names which of them each charged
    /// slot takes from, and every seat not in `seats` dropped.
    fn projected(mut self, victims: &[PlayerId], seats: &BTreeSet<PlayerId>) -> (Self, i64) {
        let charged = (victims.iter())
            .filter_map(|seat| self.life.remove(seat))
            .sum();
        self.life.retain(|seat, _| seats.contains(seat));
        self.poison.retain(|seat, _| seats.contains(seat));
        self.energy.retain(|seat, _| seats.contains(seat));
        (self, charged)
    }
}

/// CR 401.2: whether `moved` is at most `edge`, the life with no hidden card firing a charging
/// observer, and short of it by at most `charge`, the life those firings can take.
fn within_charge(edge: i64, moved: i64, charge: i64) -> bool {
    (edge.saturating_sub(charge)..=edge).contains(&moved)
}

/// CR 603.2c + CR 733.2a: what one repetition did that a judged take is held to: how often each
/// counted trigger fired, and its motion.
#[derive(Debug, Clone, Default, PartialEq)]
struct RepetitionResult {
    fired: HashMap<FiredTrigger, u32>,
    motion: Motion,
    /// How a performed repetition that did not come round ended; `None` when it came round.
    ended: Option<std::mem::Discriminant<CycleEnd>>,
}

/// A reference replay that did not come round.
#[derive(Debug, Clone, PartialEq)]
struct ReferenceEnd;

/// CR 733.2a: what a run does with each repetition's result.
#[derive(Debug, Clone, Default)]
enum Judging {
    #[default]
    Off,
    /// A holder's-view replay, recording its result as the reference.
    Reference(Option<RepetitionResult>),
    /// A judged take's live repetition at 0-based `index`, held to the reference (with its
    /// hidden-card charge) and, where the take's statement still holds the repetition once its own
    /// answers are noted, to the motion stated for it.
    Against {
        reference: Result<(RepetitionResult, i64), ReferenceEnd>,
        index: u32,
    },
}

/// One repetition's result as a judged or reference run walks it.
struct Judge {
    start: ResourceVector,
    /// The start frame, kept when the repetition is held to a stated motion.
    frame: Option<GameState>,
    /// Every entry seen on the stack, with its key when it is a triggered ability.
    keys: HashMap<ObjectId, Option<(FiredTrigger, TriggerCause)>>,
    fired: HashMap<FiredTrigger, u32>,
    /// The motion relieved keys' resolutions made.
    relieved: Motion,
}

impl Judge {
    /// The walk of the repetition `end` runs from `replay`; `None` when it is not judged. Entries
    /// standing at its start are keyed for attribution, not counted.
    fn of(replay: &GameState, end: &FrameEnd) -> Option<Self> {
        let frame = match &*end.judging.borrow() {
            Judging::Off => return None,
            Judging::Against { index, .. } => end.stated(*index).is_some().then(|| replay.clone()),
            Judging::Reference(_) => None,
        };
        Some(Self {
            start: ResourceVector::snapshot(replay),
            frame,
            keys: (replay.stack.iter())
                .map(|entry| (entry.id, FiredTrigger::of(replay, entry)))
                .collect(),
            fired: HashMap::new(),
            relieved: Motion::default(),
        })
    }

    /// CR 603.2c: counts each entry new on the stack; a counted key firing more often than the
    /// reference's ends the repetition before it resolves (CR 733.2a).
    fn walk(&mut self, replay: &GameState, end: &FrameEnd) -> Result<(), OfferRefusal> {
        let relieved = end.judged.as_deref().unwrap_or_default();
        for entry in replay.stack.iter() {
            if self.keys.contains_key(&entry.id) {
                continue;
            }
            let keyed = FiredTrigger::of(replay, entry);
            self.keys.insert(entry.id, keyed.clone());
            // CR 603.2 + CR 401.2: a departure-caused firing is the hidden cards' to count, and a
            // relieved key's is relief's.
            let Some((key, TriggerCause::Other)) = keyed else {
                continue;
            };
            if relieved.contains(&key) {
                continue;
            }
            let count = self.fired.entry(key.clone()).or_insert(0);
            *count += 1;
            // CR 733.2a + CR 603.2c: more firings than the replay made.
            if let Judging::Against {
                reference: Ok((reference, _)),
                ..
            } = &*end.judging.borrow()
            {
                if *count > reference.fired.get(&key).copied().unwrap_or(0) {
                    return Err(OfferRefusal::RepetitionDiverged);
                }
            }
        }
        Ok(())
    }

    /// CR 117.4: [`pass`]; on a judged walk, its motion relieved when it resolved only relieved
    /// keys' entries.
    fn pass(
        judge: Option<&mut Self>,
        replay: &mut GameState,
        player: PlayerId,
        performed: &mut Vec<String>,
        events: &mut Vec<GameEvent>,
        end: &FrameEnd,
    ) -> Result<(), OfferRefusal> {
        let Some(judge) = judge else {
            return pass(replay, player, performed, events);
        };
        let standing: Vec<ObjectId> = replay.stack.iter().map(|entry| entry.id).collect();
        let before = ResourceVector::snapshot(replay);
        pass(replay, player, performed, events)?;
        let relieved = end.judged.as_deref().unwrap_or_default();
        let left = |id: &ObjectId| replay.stack.iter().all(|entry| entry.id != *id);
        // CR 401.2: a pass that resolved any entry whose motion counts counts its whole motion.
        if standing.last().is_some_and(left)
            && standing.iter().filter(|&id| left(id)).all(
                |id| matches!(judge.keys.get(id), Some(Some((key, _))) if relieved.contains(key)),
            )
        {
            let motion = Motion::between(&before, &ResourceVector::snapshot(replay));
            judge.relieved.add(&motion, 1);
        }
        Ok(())
    }

    /// CR 733.2a: at the end of a performed repetition, `ended` how it ended when it did not come
    /// round, records its result on a reference run, or holds a judged one to the reference.
    fn finish(
        self,
        replay: &GameState,
        end: &FrameEnd,
        ended: Option<std::mem::Discriminant<CycleEnd>>,
    ) -> Result<(), OfferRefusal> {
        // CR 119.3 + CR 122.1 + CR 401.2: the motion, less what relieved keys made.
        let mut motion = Motion::between(&self.start, &ResourceVector::snapshot(replay));
        motion.add(&self.relieved, -1);
        let result = RepetitionResult {
            fired: self.fired,
            motion,
            ended,
        };
        match &mut *end.judging.borrow_mut() {
            Judging::Off => Ok(()),
            Judging::Reference(recorded) => {
                *recorded = Some(result);
                Ok(())
            }
            Judging::Against { reference, index } => {
                let stated = end.stated(*index);
                let charge = end
                    .statement
                    .as_ref()
                    .and_then(|statement| statement.charge(*index + 1, end.first_reanswer()));
                let held = match (stated, ended) {
                    // CR 733.2a + CR 733.2c: a repetition that came round moves what the offer
                    // states for it on the seats still in the game, or the take ends before it.
                    (Some(stated), None) => {
                        let seats = seats(replay);
                        reference.as_ref().is_ok_and(|(reference, _)| {
                            reference.fired == result.fired && reference.ended == result.ended
                        }) && (self.frame.as_ref()).is_some_and(|start| {
                            let (victims, charge) =
                                (&stated.declarable_victims[..], stated.hidden_charge);
                            // CR 401.2: relieved as the statement is, by the certificate's caused
                            // amounts over this repetition's own frames.
                            let moved =
                                ResourceVector::published_period(start, replay, end.holder).0;
                            let (mut stated, stated_pooled) = Motion::of(stated.delta.clone())
                                .held_from(&self.start)
                                .projected(victims, &seats);
                            let (mut live, live_pooled) =
                                Motion::of(moved).projected(victims, &seats);
                            // CR 401.2: the statement is a worst-case bound on the proposer's
                            // life, which its certificate charges for hidden cards; every other
                            // seat and axis is held to equality.
                            let stated_life = stated.life.remove(&end.holder).unwrap_or(0);
                            let live_life = live.life.remove(&end.holder).unwrap_or(0);
                            within_charge(stated_life.saturating_add(charge), live_life, charge)
                                && (stated, stated_pooled) == (live, live_pooled)
                        })
                    }
                    // CR 733.2a + CR 603.2c: the replay's result, how it ended included; a game
                    // that ends mid-repetition moves only part of a stated one.
                    // CR 401.2: the holder's-view reference fires nothing on hidden cards, so the
                    // proposer's life may fall short of it by the statement's charge, else by the
                    // reference's own.
                    _ => reference.as_ref().is_ok_and(|(reference, twin_charge)| {
                        let charge = charge.unwrap_or(*twin_charge);
                        let (expected, edge) = reference.motion.clone().without_life(end.holder);
                        let (live, moved) = result.motion.clone().without_life(end.holder);
                        within_charge(edge, moved, charge)
                            && (&reference.fired, reference.ended, expected)
                                == (&result.fired, result.ended, live)
                    }),
                };
                if held {
                    Ok(())
                } else {
                    Err(OfferRefusal::RepetitionDiverged)
                }
            }
        }
    }
}

/// The one owner of cycle end and seat liveness for the six replay entry points: `replay_period`'s
/// second cycle, `ReplayedPeriod::floors`, `mandatory_reading`, the counting replay's `Count`,
/// `perform_declared_to` and the take's `perform_cycle`.
/// Where a cycle must end: priority back with `holder`, with the frame's top of stack and at least
/// its depth (accumulation beneath is admitted), at a window the period's reach admits.
#[derive(Clone)]
struct FrameEnd {
    reach: PeriodReach,
    depth: usize,
    /// CR 800.4a: the frame's stack entries, each with the seats whose departure removes it (its
    /// controller and its object's owner).
    entries: Vec<(ObjectId, [PlayerId; 2])>,
    holder: PlayerId,
    top: Option<TopOfStack>,
    /// The period's least stack height ([`period_standing`]), counted as `depth_at` counts.
    standing_depth: usize,
    /// CR 104.4b + CR 733.2a: the frame as `play_trace::period_start` bounds its period.
    base: play_trace::FrameBase,
    /// CR 800.4a: the seats in the game where the run of repetitions began.
    seats: BTreeSet<PlayerId>,
    /// CR 603.3b: each order the record made, by the triggers it ordered, as the run applied it.
    related: std::cell::RefCell<Vec<Vec<OrderKey>>>,
    /// CR 514.1 + CR 733.2a: whether the run answers its holder's cleanup discard by selection.
    cleanup: CleanupBound,
    /// CR 603.3d + CR 733.2a: the target answers the run gave triggers the record does not answer.
    announced: std::cell::RefCell<Vec<PinnedDecision>>,
    /// CR 733.2a: in the confirmer's runs, the start frame's next object id; only objects below it
    /// are selected.
    selects_below: Option<u64>,
    /// The period's relieved keys when its take is judged ([`ConfirmedPeriod`]'s `judged`).
    judged: Option<Vec<FiredTrigger>>,
    /// CR 733.2a: what the offer a take performs states, and through which repetition.
    statement: Option<TakeStatement>,
    /// CR 733.2a: on a declared run observed against a record, the record and the first
    /// repetition at which the run answered a prompt otherwise.
    reanswered: Option<Reanswered>,
    judging: std::cell::RefCell<Judging>,
    /// CR 401.2 + CR 733.2a: on a take's re-performed repetition, what it does about the cards
    /// hidden from its holder at its start.
    reveal: std::cell::RefCell<Option<Reveal>>,
    /// The first item the run's last repetition had not made when it refused.
    stop: std::cell::Cell<Option<usize>>,
    answers: UnaskedAnswers,
    /// The reads of the period's stamped stored answers ([`StandingRead`]).
    standing: Vec<StandingRead>,
    /// CR 701.23a: each answer the run gave its holder's search inside its window, in order.
    searched: std::cell::RefCell<Vec<SearchAnswer>>,
    /// CR 701.23h + CR 733.2a: on a take, the cards its holder's one dialogue chose for all of
    /// its searches.
    picks: Vec<ObjectId>,
    /// CR 733.2a: the payments of the run's first repetition, once it came round.
    payments: std::cell::RefCell<Option<std::sync::Arc<Payments>>>,
}

/// CR 701.23a: one answer to a search inside its window: how many cards of each name its pool
/// offered and its answer found, and the cards it found.
#[derive(Clone, Debug)]
struct SearchAnswer {
    owner: PlayerId,
    pool: BTreeMap<String, u32>,
    picks: BTreeMap<String, u32>,
    found: Vec<ObjectId>,
}

impl SearchAnswer {
    /// The answer `action` gives `replay`'s prompt, when that is a search inside its window.
    fn of(replay: &GameState, action: &GameAction) -> Option<Self> {
        let (
            WaitingFor::SearchChoice {
                player,
                cards: pool,
                ..
            },
            GameAction::SelectCards { cards: picks },
        ) = (&replay.waiting_for, action)
        else {
            return None;
        };
        (replay.library_search_memory.as_deref()?.open == Some(*player)).then(|| {
            let names = |ids: &[ObjectId]| {
                let mut names = BTreeMap::new();
                for object in ids.iter().filter_map(|id| replay.objects.get(id)) {
                    *names.entry(object.name.clone()).or_insert(0) += 1;
                }
                names
            };
            Self {
                owner: *player,
                pool: names(pool),
                picks: names(picks),
                found: picks.clone(),
            }
        })
    }
}

/// Which of the answers open to them the other players give in a play-out, and which of their
/// results its random draws have.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OthersGive {
    /// The first, a target at the holder.
    First,
    /// The last, a target at the holder.
    Last,
    /// The first, a target at the holder's creature nearest to lethal damage, which may be the
    /// blocker they need.
    AtCreature,
}

/// The most a play-out left to the other players or to chance.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
enum LeftOpen {
    #[default]
    Nothing,
    /// What the first and the last answer show: a block, a scry, a discard, a random result.
    Once,
    /// A "may", a target or an order, answered anew for each of many triggers, so that an answer to
    /// some and not to others can do what no one answer to all does.
    Each,
    /// The same, with a creature of the holder's among the targets.
    EachCreature,
}

/// How a play-out of a board answers its prompts.
struct PlayOut<'a> {
    end: &'a FrameEnd,
    others_give: OthersGive,
    left_open: LeftOpen,
    /// The holder's answers that have kept the loop going, and the new ones given in this round.
    looped: Vec<Tried>,
    given: Vec<Tried>,
}

/// CR 704.5g: the damage still to be marked on `id` before it is lethal.
fn left_to_lethal(state: &GameState, id: ObjectId) -> u32 {
    (state.objects.get(&id)).map_or(0, |object| {
        let marked = object.damage_marked(Reader::Outside);
        crate::game::lethal_damage::lethal_damage_still_owed(state, object, marked, false, &[])
    })
}

/// An answer of a play-out's holder and the one object it names, as it was then.
#[derive(Clone, Debug)]
struct Tried {
    answer: GameAction,
    /// Its characteristics, counters and status.
    look: Option<LKISnapshot>,
    left: u32,
}

impl Tried {
    fn at(state: &GameState, answer: &GameAction) -> Self {
        let ids = answer.related_object_ids();
        let named = ids.first().filter(|_| ids.len() == 1);
        let object = named.and_then(|id| state.objects.get(id));
        Self {
            answer: answer.clone(),
            look: object.map(|object| object.snapshot_public_characteristics()),
            left: named.map_or(0, |&id| left_to_lethal(state, id)),
        }
    }

    /// Whether giving `now` shows nothing this did not: the same answer, its object no nearer to
    /// lethal damage, or one of its kind naming an object just like it.
    fn shows(&self, now: &Self) -> bool {
        self.answer == now.answer && now.left >= self.left
            || discriminant(&self.answer) == discriminant(&now.answer)
                && self.look.is_some()
                && (&self.look, self.left) == (&now.look, now.left)
    }
}

/// CR 733.2a: how a board turns out for a shortcut's holder, who makes no new play from it, the
/// worse later.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Outlook {
    /// They are in the game with nothing under way, the loop comes round whatever they answer, or
    /// their side wins (CR 104.2a) whatever the other players choose.
    Lives,
    /// The engine stopped short of an end.
    Unfinished,
    /// CR 104.3 + CR 104.4: they lose the game, it ends in a draw, or they win it only by an
    /// answer another player need not give.
    Dies,
}

/// CR 733.2a: what a run does with a recorded answer whose prompt never comes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum UnaskedAnswers {
    /// It stays pending: the run holds a repetition to its recorded game choices.
    Pending,
    /// It lapses: the run asks only whether the plays can be made.
    Lapse,
}

/// CR 401.2 + CR 733.2a: what a take's re-performed repetition does about the cards hidden from
/// its holder at its start.
#[derive(Clone, Debug)]
pub(crate) enum Reveal {
    /// Notes `last`, the last beat at whose top one of `hidden` (read at beat 0) became visible
    /// to the holder.
    Watch {
        hidden: Option<BTreeSet<ObjectId>>,
        last: Option<usize>,
    },
    /// Stops at the holder's first priority at the top of this beat or a later one.
    StopAfter(usize),
}

/// CR 733.2a: a declaration, walked or taken, changes a statement only from the first repetition
/// whose replay gives a different answer than the record gave.
#[derive(Clone)]
struct Reanswered {
    /// The declaration with the record's pins in place of its own.
    record: DecisionTemplate,
    /// The first 0-based repetition answered otherwise.
    first: std::cell::Cell<Option<u32>>,
}

impl Reanswered {
    fn against(declared: &DecisionTemplate, measured: &[PinnedDecision]) -> Self {
        Self {
            record: DecisionTemplate {
                decisions: measured.to_vec(),
                ..declared.clone()
            },
            first: std::cell::Cell::new(None),
        }
    }
}

/// CR 733.2a: what a take is held to: the offer's signature, through the repetition before
/// `until` (the period's `stated_until`).
#[derive(Clone)]
pub(crate) struct TakeStatement {
    signature: crate::analysis::resource::PeriodSignature,
    until: Option<u32>,
}

impl TakeStatement {
    /// CR 733.2a: the motion stated for repetition `k` (1 is the offer's first), before `until`
    /// and before the run's first re-answered 0-based repetition `reanswered`.
    fn stated(
        &self,
        k: u32,
        reanswered: Option<u32>,
    ) -> Option<std::borrow::Cow<'_, crate::analysis::resource::PeriodicDelta>> {
        use crate::analysis::resource::SignatureScope;
        if self.until.is_some_and(|until| k >= until) || reanswered.is_some_and(|first| k > first) {
            return None;
        }
        match self.signature.scope {
            SignatureScope::OneRepetition => {
                (k == 1).then_some(std::borrow::Cow::Borrowed(&self.signature.period))
            }
            SignatureScope::EveryRepetition | SignatureScope::Unbounded => {
                Some(self.signature.period.repetition(k))
            }
        }
    }

    /// CR 401.2: the hidden-card charge of repetition `k`; `None` where a counted statement
    /// states none, which leaves the reference's.
    fn charge(&self, k: u32, reanswered: Option<u32>) -> Option<i64> {
        use crate::analysis::resource::SignatureScope;
        match self.signature.scope {
            SignatureScope::OneRepetition => self
                .stated(k, reanswered)
                .map(|period| period.hidden_charge),
            SignatureScope::EveryRepetition | SignatureScope::Unbounded => {
                Some(self.signature.period.repetition(k).hidden_charge)
            }
        }
    }
}

/// CR 603.3b: a trigger an ordering prompt asks about, by its source and its ability with the
/// trigger's own identity cleared, ranked among equal ones.
pub(crate) type OrderKey = (
    (ObjectId, Box<crate::types::ability::ResolvedAbility>),
    usize,
);

/// CR 733.2a + CR 800.4a + CR 104.2a: how one replayed repetition ended.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum CycleEnd {
    /// It came round at its frame end.
    CameRound,
    /// CR 800.4a: a seat other than its holder left in it and it did not come round.
    Departed(OfferRefusal),
    /// CR 104.2a + CR 704.3: the game ended in it with its holder the winner.
    HolderWon(OfferRefusal),
    /// CR 800.4a: its holder left the game in it.
    HolderLeft(OfferRefusal),
    /// CR 514.1: it stopped where its holder awaits its own cleanup discard.
    HolderCleanup(OfferRefusal),
    Refused(OfferRefusal),
}

impl CycleEnd {
    /// Whether the repetition was performed, so it is counted.
    pub(crate) fn performed(&self) -> bool {
        matches!(
            self,
            Self::CameRound | Self::Departed(_) | Self::HolderWon(_) | Self::HolderLeft(_)
        )
    }

    /// Why a cycle that did not come round stopped.
    pub(crate) fn refusal(&self) -> Option<&OfferRefusal> {
        match self {
            Self::CameRound => None,
            Self::Departed(refusal)
            | Self::HolderWon(refusal)
            | Self::HolderLeft(refusal)
            | Self::HolderCleanup(refusal)
            | Self::Refused(refusal) => Some(refusal),
        }
    }
}

/// CR 800.4a: whether a seat of `seats` is no longer in the game at `state`.
fn left_since(seats: &BTreeSet<PlayerId>, state: &GameState) -> bool {
    seats
        .iter()
        .any(|&seat| !crate::game::players::is_alive(state, seat))
}

/// How a cycle `holder` began with `started` in the game, refused with `refusal` at `replay`,
/// ended.
fn stopped(
    replay: &GameState,
    holder: PlayerId,
    started: &BTreeSet<PlayerId>,
    refusal: OfferRefusal,
) -> CycleEnd {
    if refusal == OfferRefusal::RepetitionDiverged {
        // CR 733.2a + CR 733.2c: a diverged repetition is not the one proposed, whatever else
        // happened in it, so the take ends before it.
        CycleEnd::Refused(refusal)
    } else if replay
        .game_end
        .as_ref()
        .and_then(|game_end| game_end.winner)
        .is_some_and(|winner| super::topology::winning_side(replay, winner).contains(&holder))
    {
        // CR 104.2a + CR 810.8a + CR 704.3: the holder won in it, with its team if it has one.
        CycleEnd::HolderWon(refusal)
    } else if !crate::game::players::is_alive(replay, holder) {
        // CR 800.4a: the holder left the game in it.
        CycleEnd::HolderLeft(refusal)
    } else if matches!(replay.waiting_for, WaitingFor::DiscardToHandSize { player, .. } if player == holder)
    {
        // CR 514.1: the holder's own cleanup discard is no choice the period contains.
        CycleEnd::HolderCleanup(refusal)
    } else if replay.game_end.is_none() && left_since(started, replay) {
        // CR 800.4a: another seat left the game in it.
        CycleEnd::Departed(refusal)
    } else {
        CycleEnd::Refused(refusal)
    }
}

impl FrameEnd {
    fn of(frame: &GameState, holder: PlayerId, reach: PeriodReach, standing_depth: usize) -> Self {
        Self {
            reach,
            // Absolute: CR 800.4a can shrink the stack beneath it.
            depth: frame.stack.len(),
            entries: frame
                .stack
                .iter()
                .map(|entry| {
                    let owner = frame
                        .objects
                        .get(&entry.id)
                        .map_or(entry.controller, |object| object.owner);
                    (entry.id, [entry.controller, owner])
                })
                .collect(),
            holder,
            top: top_of_stack(frame),
            standing_depth,
            base: play_trace::FrameBase::of(&frame.stack),
            seats: seats(frame),
            related: Default::default(),
            cleanup: CleanupBound::Bounds,
            announced: Default::default(),
            selects_below: None,
            judged: None,
            statement: None,
            reanswered: None,
            judging: Default::default(),
            reveal: Default::default(),
            stop: Default::default(),
            answers: UnaskedAnswers::Pending,
            standing: Vec::new(),
            searched: Default::default(),
            picks: Vec::new(),
            payments: Default::default(),
        }
    }

    /// The run with the period's stamped stored answers' reads.
    fn with_standing(self, standing: Vec<StandingRead>) -> Self {
        Self { standing, ..self }
    }

    /// The first item the run's last repetition had not made when it refused.
    fn stopped_at(&self) -> Option<usize> {
        self.stop.get()
    }

    /// CR 733.2a: what the run's statement states for the repetition at 0-based `index`.
    fn stated(
        &self,
        index: u32,
    ) -> Option<std::borrow::Cow<'_, crate::analysis::resource::PeriodicDelta>> {
        (self.statement.as_ref())
            .and_then(|statement| statement.stated(index + 1, self.first_reanswer()))
    }

    /// CR 733.2a: notes the answer the run gave at 0-based `iteration`, rejected by `as_recorded`
    /// when the record answers that prompt otherwise.
    fn note_answer(&self, iteration: u32, as_recorded: impl FnOnce(&DecisionTemplate) -> bool) {
        let Some(reanswered) = &self.reanswered else {
            return;
        };
        if reanswered.first.get().is_none_or(|first| iteration < first)
            && !as_recorded(&reanswered.record)
        {
            reanswered.first.set(Some(iteration));
        }
    }

    /// The first 0-based repetition the run answered otherwise than its record.
    fn first_reanswer(&self) -> Option<u32> {
        (self.reanswered.as_ref()).and_then(|reanswered| reanswered.first.get())
    }

    /// The confirmer's run from `frame`, which answers the cleanup discard as `cleanup` says and
    /// selects the targets of triggers the record does not answer.
    fn confirming(
        frame: &GameState,
        holder: PlayerId,
        reach: PeriodReach,
        standing_depth: usize,
        cleanup: CleanupBound,
    ) -> Self {
        Self {
            cleanup,
            selects_below: Some(frame.next_object_id),
            ..Self::of(frame, holder, reach, standing_depth)
        }
    }

    /// CR 800.4a: whether a seat living where the run began has left the game at `state`.
    fn departed(&self, state: &GameState) -> bool {
        left_since(&self.seats, state)
    }

    /// CR 800.4a: the frame's entries that left the stack with a seat that has since left.
    fn gone_beneath(&self, state: &GameState) -> usize {
        self.entries
            .iter()
            .filter(|(id, removers)| {
                !state.stack.iter().any(|entry| entry.id == *id)
                    && removers.iter().any(|seat| {
                        self.seats.contains(seat) && !crate::game::players::is_alive(state, *seat)
                    })
            })
            .count()
    }

    /// The frame's depth as `state`'s stack stands for it: its height plus what CR 800.4a took.
    fn depth_at(&self, state: &GameState) -> usize {
        state.stack.len() + self.gone_beneath(state)
    }

    /// CR 733.2a: performs one repetition of `items` from `replay` and classifies how it ended.
    fn repeat(
        &self,
        replay: &mut GameState,
        items: &[PeriodItem],
        choices: &mut Vec<PinnedDecision>,
        frames: Option<&mut Vec<GameState>>,
        events: &mut Vec<GameEvent>,
        declared: Declared<'_>,
    ) -> CycleEnd {
        let started = seats(replay);
        match replay_cycle_ordered(replay, items, self, choices, frames, events, None, declared) {
            Ok(_) => CycleEnd::CameRound,
            Err(refusal) => stopped(replay, self.holder, &started, refusal),
        }
    }

    /// Whether the cycle begun at window `start` may still run at `state`: the same step
    /// in-step, the same turn for a combat period (CR 500.8), and the holder's turns for an
    /// extra-turn period (CR 500.7). Nothing once the holder has left the game, whose turn goes on
    /// without it (CR 800.4a + CR 800.4j).
    fn admits(&self, start: play_trace::WindowKey, state: &GameState) -> bool {
        if !crate::game::players::is_alive(state, self.holder) {
            return false;
        }
        let now = play_trace::WindowKey::of(state);
        match self.reach {
            PeriodReach::InStep => now == start,
            PeriodReach::Combat => now.turn() == start.turn(),
            PeriodReach::ExtraTurn => state.active_player == self.holder,
        }
    }

    /// The entry on top of `state`'s stack when it lies above the standing depth, which a
    /// repetition started at `state` must resolve before it comes round.
    fn own_top(&self, state: &GameState) -> Option<StackKey> {
        (self.depth_at(state) > self.standing_depth)
            .then(|| state.stack.back().map(|entry| stack_key(state, entry)))
            .flatten()
    }

    /// Whether the cycle begun at window `start` has come round at `state`; a carried cycle only
    /// at a later window of its start's step, and one begun under `own_top` only once it left.
    fn reached(
        &self,
        start: play_trace::WindowKey,
        state: &GameState,
        own_top: Option<&StackKey>,
    ) -> bool {
        matches!(state.waiting_for, WaitingFor::Priority { player } if player == self.holder)
            && self.recurs(start, state, own_top)
    }

    /// [`Self::reached`], whoever has priority at `state`.
    fn recurs(
        &self,
        start: play_trace::WindowKey,
        state: &GameState,
        own_top: Option<&StackKey>,
    ) -> bool {
        let now = play_trace::WindowKey::of(state);
        let window = match self.reach {
            PeriodReach::InStep => true,
            PeriodReach::Combat | PeriodReach::ExtraTurn => {
                now.phase() == start.phase() && now != start
            }
        };
        window
            && matches!(state.waiting_for, WaitingFor::Priority { .. })
            && self.depth_at(state) >= self.depth
            && top_of_stack(state) == self.top
            && !top_is_batched_sibling(state)
            // CR 405.5 + CR 400.7: a repetition comes round only once the entry it started under,
            // above the standing depth, has resolved; a spell cast again is a new object.
            && own_top.is_none_or(|own| {
                !(state.stack.iter()).any(|entry| stack_key(state, entry) == *own)
            })
    }

    /// CR 117.4 + CR 506.1: whether nothing is under way at `state`: no entry on the stack, and no
    /// combat but one whose attack is still to be declared and may be empty (CR 508.1d).
    fn settled(&self, state: &GameState) -> bool {
        match state.waiting_for {
            WaitingFor::DeclareAttackers { .. } => {
                crate::game::combat::validate_attack_declaration(state, &[], &[]).is_ok()
            }
            WaitingFor::Priority { .. } => state.stack.is_empty() && !state.phase.is_combat(),
            _ => false,
        }
    }

    /// CR 608.1 + CR 733.2a: how `board` turns out for the holder: the worst of what the answers in
    /// [`OthersGive`] lead to, where another player or chance has a choice.
    fn outlook(&self, board: &GameState, items: &[PeriodItem]) -> Outlook {
        let _probe = SimulationProbeGuard::enter();
        if self.settled(board) {
            return Outlook::Lives;
        }
        let looped: Vec<_> = (items.iter())
            .filter(|item| item.seat == self.holder)
            .filter(|item| matches!(item.action, GameAction::ChooseTarget { target: Some(_) }))
            .map(|item| Tried::at(board, &item.action))
            .collect();
        let line = |others_give| {
            let mut play = PlayOut {
                end: self,
                others_give,
                left_open: LeftOpen::Nothing,
                looped: looped.clone(),
                given: Vec::new(),
            };
            (play.run(board.clone()), play.left_open)
        };
        let (first, open) = line(OthersGive::First);
        [
            (OthersGive::Last, open >= LeftOpen::Once),
            (OthersGive::AtCreature, open == LeftOpen::EachCreature),
        ]
        .into_iter()
        .filter(|(_, shows)| *shows)
        .fold(first, |worst, (give, _)| match worst {
            Outlook::Dies => worst,
            Outlook::Lives | Outlook::Unfinished => worst.max(line(give).0),
        })
    }

    /// CR 733.2a: the most of the `most` repetitions of `items` performed from `from` whose board
    /// the holder is not shown to lose from ([`Self::outlook`]); `None` where the work ended before
    /// that was known. The counts nearest `most` are asked about first, because a later repetition
    /// may win or pay for what the first ones leave over. `held` and `survival`'s are the boards the
    /// performance has, each with the repetition it ends.
    fn survived(
        &self,
        from: &GameState,
        items: &[PeriodItem],
        declared: Option<&DecisionTemplate>,
        most: u32,
        held: [Option<(u32, &GameState)>; 2],
        survival: &Survival,
    ) -> Option<u32> {
        use crate::game::period_batch::{perform_observed, Reads, Schedule, Starts, Until};
        let further = |board: &GameState, start: u32, more: u32| {
            let run = TakeRun(self.clone());
            let repetition = Repetition {
                run: &run,
                items,
                outcomes: Outcomes::Refused,
                declared,
                frame: Frame::HolderView,
                charge: None,
                starts: Starts::Dropped,
            };
            let mut board = board.clone();
            perform_observed(
                &mut board,
                &repetition,
                start,
                Until::Count(more),
                None,
                Schedule::Measured,
                Some(&mut |_| Reads::Frames),
            );
            board
        };
        let reached = held[1].is_none_or(|(at, _)| at >= most);
        let mut boards = vec![(0, from)];
        boards.extend(survival.boards.iter().map(|(at, board)| (*at, board)));
        boards.extend(held.into_iter().flatten());
        boards.sort_by_key(|(at, _)| *at);
        // The board `count` ends on and whether it stands; `None` where the work ends that. What the
        // performance was checked over before the board below `count` is not paid for from the work.
        let (last, on_the_way) = (most.saturating_sub(8), std::cell::OnceCell::new());
        let ask = |count: u32| {
            let (at, below) = boards[boards.partition_point(|(at, _)| *at < count).max(1) - 1];
            checked_to(at);
            if work_spent() {
                return None;
            }
            let board = match boards.iter().find(|(at, _)| *at == count) {
                Some((_, board)) => (*board).clone(),
                // The counts just below the last share one performance on the way to them.
                None if at < last && last <= count => {
                    let last_on = on_the_way.get_or_init(|| further(below, at, last - at));
                    further(last_on, last, count - last)
                }
                None => further(below, at, count - at),
            };
            let outlook = self.outlook(&board, items);
            (outlook != Outlook::Unfinished || !work_spent())
                .then(|| (outlook != Outlook::Dies).then_some(board))
        };
        let near = ([0, 1, 2, 4, 8].into_iter())
            .filter_map(|below| most.checked_sub(below))
            .filter(|_| reached);
        let (mut safe, mut board, mut lost) = (0, from.clone(), None);
        for count in near.chain(boards.iter().rev().map(|(at, _)| *at)) {
            if count == 0 || count > most || lost.is_some_and(|lost| lost <= count) {
                continue;
            }
            match ask(count) {
                Some(Some(stands)) => {
                    (safe, board) = (count, stands);
                    break;
                }
                Some(None) => lost = Some(count),
                None => {}
            }
        }
        if safe == most {
            return Some(most);
        }
        let mut lost = lost?;
        let mut step = if safe == 0 { 1 } else { lost };
        while lost - safe > 1 {
            checked_to(safe);
            if work_spent() {
                return None;
            }
            let more = step.min((lost - safe) / 2);
            let on = further(&board, safe, more);
            if self.outlook(&on, items) == Outlook::Dies {
                lost = safe + more;
            } else {
                (safe, board) = (safe + more, on);
                step = 2 * more;
            }
        }
        if safe > 0 || reached {
            return Some(safe);
        }
        // The loop costs them the game only where none of it would not.
        (self.outlook(from, items) != Outlook::Dies).then_some(0)
    }

    /// At a frame end `state` the replay `reached`, the period's drawing steps are counted afresh
    /// only where its frame recurs.
    fn came_round(&self, state: &GameState, record: &mut OutcomeRecord) {
        if self.base.recurs_at(&state.stack) {
            record.came_round();
        }
    }
}

/// The steps a play-out has, and the further ones for each entry its board leaves on the stack.
const PLAY_OUT_STEPS: usize = 64;
const PLAY_OUT_STEPS_PER_ENTRY: usize = 8;

/// CR 608.2d: the player who may do all that the next trigger to resolve says, so that it does
/// nothing where they decline.
fn whole_may(line: &GameState) -> Option<PlayerId> {
    use crate::game::effects::{upfront_optional_gate, OptionalFeasibility};
    let entry = line.stack.back()?;
    let StackEntryKind::TriggeredAbility {
        ability,
        condition: None,
        ..
    } = &entry.kind
    else {
        return None;
    };
    let whole = ability.condition.is_none()
        && ability.player_scope.is_none()
        && ability.sub_ability.is_none()
        && ability.else_ability.is_none();
    upfront_optional_gate(line, ability, OptionalFeasibility::ProbeEntry(entry))
        .filter(|gate| {
            let stored = (gate.key.as_ref())
                .and_then(|key| line.may_trigger_auto_choice_for_live_prompt(key));
            whole && stored.is_none()
        })
        .and_then(|gate| gate.prompt_player)
}

impl PlayOut<'_> {
    /// Plays `line` on, its holder making no new play, until it shows how it turns out for them
    /// ([`Outlook`]) or its steps are used up.
    fn run(&mut self, mut line: GameState) -> Outlook {
        #[cfg(feature = "test-support")]
        crate::game::perf_counters::record_play_out(|counters| counters.lines += 1);
        let end = self.end;
        let drawn = line.rng.outcome_draws();
        let mut round = None;
        for _ in 0..PLAY_OUT_STEPS + PLAY_OUT_STEPS_PER_ENTRY * line.stack.len() {
            crate::game::period_batch::spend_step(&line);
            if work_spent() {
                break;
            }
            let won = (line.game_end.as_ref().and_then(|over| over.winner))
                .is_some_and(|won| super::topology::winning_side(&line, won).contains(&end.holder));
            if won && self.left_open < LeftOpen::Each {
                return Outlook::Lives;
            }
            if line.game_end.is_some() || !crate::game::players::is_alive(&line, end.holder) {
                return Outlook::Dies;
            }
            if end.settled(&line) {
                return Outlook::Lives;
            }
            let depth = line.stack.len();
            // CR 733.2a: the loop comes round. A round that left the stack shorter is drained; one
            // as deep is escaped only by an answer not given in it.
            let came = (round.as_ref())
                .is_none_or(|(start, own, _)| end.recurs(*start, &line, Option::as_ref(own)));
            if came {
                if let Some((_, _, before)) = round {
                    let given = std::mem::take(&mut self.given);
                    if depth >= before {
                        if given.is_empty() {
                            return Outlook::Lives;
                        }
                        self.looped.extend(given);
                    }
                }
                round = Some((play_trace::WindowKey::of(&line), end.own_top(&line), depth));
            }
            line.rng.fix_outcomes(match self.others_give {
                OthersGive::First | OthersGive::AtCreature => u64::MIN,
                OthersGive::Last => u64::MAX,
            });
            line = match self.step(line) {
                Some(next) => next,
                None => break,
            };
            close_ended_search_window(&mut line);
            if line.rng.outcome_draws() > drawn {
                self.left_open = self.left_open.max(LeftOpen::Once);
            }
        }
        Outlook::Unfinished
    }

    /// `line` after its next step: every player's pass, or the prompted player's answer; `None`
    /// where the engine takes none.
    fn step(&mut self, mut line: GameState) -> Option<GameState> {
        let act = |line: &mut GameState, seat, action| {
            #[cfg(feature = "test-support")]
            crate::game::perf_counters::record_play_out(|counters| counters.actions += 1);
            apply_for_seat_with_mode(line, seat, action, PublicFinalizeMode::RulesOnly).is_ok()
        };
        if let WaitingFor::Priority { player } = line.waiting_for {
            let declines = whole_may(&line)
                .filter(|seat| *seat == self.end.holder || self.others_give != OthersGive::Last);
            if let Some(seat) = declines {
                if seat != self.end.holder {
                    self.left_open = self.left_open.max(LeftOpen::Each);
                }
                return crate::game::stack::pop_top_stack_entry(&mut line).map(|_| line);
            }
            // CR 117.4 + CR 805.5b: nobody makes a play, so every other pass is in with this one.
            let seat = super::topology::next_team_passer(&line, player);
            let others = super::topology::all_living_players_in_team_order(&line).into_iter();
            (line.priority_passes).extend(others.filter(|other| *other != seat));
            return act(&mut line, seat, GameAction::PassPriority).then_some(line);
        }
        let seat = line.waiting_for.acting_player()?;
        let options = self.options(&line, seat);
        // Declining what one may do is always open, so it is not tried out first.
        if let [only] = options.as_slice() {
            return act(&mut line, seat, only.clone()).then_some(line);
        }
        if seat == self.end.holder {
            return options.into_iter().find_map(|option| {
                let now = Tried::at(&line, &option);
                let mut after = line.clone();
                act(&mut after, seat, option).then(|| {
                    if !self.looped.iter().any(|tried| tried.shows(&now)) {
                        self.given.push(now);
                    }
                    after
                })
            });
        }
        let open = self.leaves_open(&line);
        let mut legal = options.into_iter().filter_map(|option| {
            let mut after = line.clone();
            act(&mut after, seat, option).then_some(after)
        });
        // CR 704.5b: an answer that costs its player the game and not the holder is not assumed
        // where they have another.
        let sane = |after: &GameState| {
            let [seat, holder] =
                [seat, self.end.holder].map(|id| crate::game::players::is_alive(after, id));
            seat || !holder
        };
        let first = legal.next()?;
        if sane(&first) && self.left_open >= open {
            return Some(first);
        }
        let Some(second) = legal.next() else {
            return Some(first);
        };
        self.left_open = self.left_open.max(open);
        if sane(&first) {
            return Some(first);
        }
        let other = std::iter::once(second).chain(legal).find(sane);
        Some(other.unwrap_or(first))
    }

    /// The damage still to be marked on `id`, a creature of the holder's, before it is lethal.
    fn creature_left(&self, line: &GameState, id: ObjectId) -> Option<u32> {
        let object = (line.objects.get(&id)).filter(|object| {
            object.controller == self.end.holder
                && (object.card_types.core_types)
                    .contains(&crate::types::card_type::CoreType::Creature)
        })?;
        Some(left_to_lethal(line, object.id))
    }

    /// What an answer of another player's to `line`'s prompt leaves open.
    fn leaves_open(&self, line: &GameState) -> LeftOpen {
        let creature = |target: &TargetRef| matches!(target, TargetRef::Object(id) if self.creature_left(line, *id).is_some());
        match &line.waiting_for {
            WaitingFor::TriggerTargetSelection { selection, .. }
                if selection.current_legal_targets.iter().any(creature) =>
            {
                LeftOpen::EachCreature
            }
            WaitingFor::OptionalEffectChoice { .. }
            | WaitingFor::OpponentMayChoice { .. }
            | WaitingFor::TriggerTargetSelection { .. }
            | WaitingFor::OrderTriggers { .. } => LeftOpen::Each,
            _ => LeftOpen::Once,
        }
    }

    /// `seat`'s answers to `line`'s prompt, the one it gives first. The holder's is one that has not
    /// kept the loop going where there is one, aims at a player last, and declines what they may do.
    /// Another player's is the one [`OthersGive`] names.
    fn options(&self, line: &GameState, seat: PlayerId) -> Vec<GameAction> {
        let [accept, decline] =
            [true, false].map(|accept| GameAction::DecideOptionalEffect { accept });
        // CR 603.3b: triggers the shortcut ordered go on being ordered so; another order would hide
        // that the loop comes round.
        let ordered = related_order(line, self.end, &[], &mut []);
        let mut options = match &line.waiting_for {
            _ if ordered.is_some() => ordered.into_iter().collect(),
            WaitingFor::OptionalEffectChoice { .. }
            | WaitingFor::OpponentMayChoice { .. }
            | WaitingFor::TributeChoice { .. } => vec![decline, accept.clone()],
            WaitingFor::DeclareBlockers {
                valid_block_targets,
                ..
            } => crate::game::combat::fewest_and_most_blocks(line, seat, valid_block_targets)
                .map(|assignments| GameAction::DeclareBlockers { assignments })
                .to_vec(),
            _ => crate::ai_support::legal_actions(line),
        };
        let holder = TargetRef::Player(self.end.holder);
        let at_holder = |option: &GameAction| match option {
            GameAction::ChooseTarget { target } => target.as_ref() == Some(&holder),
            GameAction::SelectTargets { targets } => targets.contains(&holder),
            _ => false,
        };
        if seat != self.end.holder {
            if self.others_give == OthersGive::Last {
                options.reverse();
            }
            options.sort_by_key(|option| {
                let creature = match option {
                    GameAction::ChooseTarget {
                        target: Some(TargetRef::Object(id)),
                    } if self.others_give == OthersGive::AtCreature => {
                        self.creature_left(line, *id)
                    }
                    _ => None,
                };
                (creature.unwrap_or(u32::MAX), !at_holder(option))
            });
            return options;
        }
        options.reverse();
        options.sort_by_key(|option| {
            let now = Tried::at(line, option);
            let tried = self.looped.iter().any(|tried| tried.shows(&now));
            let at_player = matches!(
                option,
                GameAction::ChooseTarget {
                    target: Some(TargetRef::Player(_))
                }
            );
            let least = at_holder(option) || *option == accept;
            (tried, at_player, least)
        });
        options
    }
}

/// CR 705.1 + CR 706.1: what random outcomes wrote: the objects an outcome's step created, and
/// the counters it changed on the others.
#[derive(Debug, Clone, Default)]
pub(crate) struct Written {
    created: BTreeSet<ObjectId>,
    countered: BTreeSet<(ObjectId, crate::types::counter::CounterType)>,
}

impl Written {
    const NONE: Written = Written {
        created: BTreeSet::new(),
        countered: BTreeSet::new(),
    };

    /// What the step from `before`'s objects to `after` wrote.
    fn of_step(before: &crate::types::object_map::ObjectMap, after: &GameState) -> Written {
        let mut written = Written::default();
        for (id, object) in after.objects.iter() {
            let Some(prior) = before.get(id) else {
                written.created.insert(*id);
                continue;
            };
            for counter in object
                .counters(Reader::Outside)
                .keys()
                .chain(prior.counters(Reader::Outside).keys())
            {
                if object.counters(Reader::Outside).get(counter)
                    != prior.counters(Reader::Outside).get(counter)
                {
                    written.countered.insert((*id, counter.clone()));
                }
            }
        }
        written
    }

    fn extend(&mut self, other: &Written) {
        self.created.extend(other.created.iter().copied());
        self.countered.extend(other.countered.iter().cloned());
    }

    fn objects(&self) -> BTreeSet<ObjectId> {
        let countered = self.countered.iter().map(|(id, _)| *id);
        self.created.iter().copied().chain(countered).collect()
    }
}

/// CR 705.1 + CR 706.1 + CR 400.7 + CR 111.7: every object a period's random outcomes wrote
/// leaves the zone it was written in within the cycle, feeding no choice, no player and no
/// reader on the way, so no outcome is a way to stop the period; `written` is what the reading's
/// outcomes wrote.
#[derive(Debug, Clone)]
pub(crate) struct OutcomeCertificate {
    written: Written,
}

/// A reading's first-cycle writes, followed until each leaves the zone it was written in.
#[derive(Default)]
struct Lifetime {
    second_cycle: bool,
    /// Each object the first cycle's outcomes wrote or could have written, and its zone then.
    first: Vec<(ObjectId, crate::types::zones::Zone)>,
    /// Those that have since left that zone.
    left: BTreeSet<ObjectId>,
    /// Each priority frame from the write while one is still in its zone.
    frames: Vec<GameState>,
    /// The triggered abilities that wrote, and those that moved a written object out of its zone.
    authors: Vec<crate::types::ability::TriggerDefinitionRef>,
    /// An outcome fed a player or a prompt, or a confining move changed a player.
    escaped: bool,
    /// The outcome-keyed triggers that fire on no outcome of a drawing step.
    refused: Vec<crate::types::ability::TriggerDefinitionRef>,
}

impl Lifetime {
    /// Whether a written object is still in the zone it was written in at `state`.
    fn holds(&self, state: &GameState) -> bool {
        self.first.iter().any(|(id, zone)| {
            !self.left.contains(id) && state.objects.get(id).is_some_and(|o| o.zone == *zone)
        })
    }
}

/// While outcomes are admitted: how many outcome draws the replays kept and what they wrote.
#[derive(Default)]
struct OutcomeRecord {
    kept: u64,
    /// The outcomes of kept draws, drawn or not, that open a choice a card names.
    choices: Vec<DrawnResult>,
    /// A step showed what no one forced outcome reproduces: several dice or coins at once, a roll
    /// with no numerical result, or a second drawing step before the period's frame came round.
    unforceable: bool,
    /// The steps that drew an outcome since the replay last passed the period's frame.
    period_drawing_steps: u32,
    written: Written,
    lifetime: Option<Lifetime>,
}

/// The state a step's record compares against, read before the step.
struct BeforeStep {
    objects: crate::types::object_map::ObjectMap,
    players: Vec<PlayerMarks>,
    /// The triggered ability resolving, or on top of the stack.
    resolving: Option<crate::types::ability::TriggerDefinitionRef>,
    /// What any outcome of the ability resolving, or on top of the stack, can write.
    can_write: Option<OutcomeWrites>,
    /// The outcomes whose branch of that ability names a choice.
    branch_choices: Vec<DrawnResult>,
}

/// CR 705.1 + CR 706.1: what any outcome of a coin flip or die roll can write, read from its
/// definition: counters on its source, and whether an outcome creates objects.
#[derive(Default)]
struct OutcomeWrites {
    objects: BTreeSet<ObjectId>,
    creates: bool,
}

impl OutcomeWrites {
    /// Every outcome branch of `effect`, whose source is `source`; `None` when `effect` draws no
    /// branched outcome or a branch does anything else.
    fn of(effect: &crate::types::ability::Effect, source: ObjectId) -> Option<Self> {
        use crate::types::ability::{Effect, TargetFilter};
        let branches = outcome_branches(effect);
        if branches.is_empty() {
            return None;
        }
        let mut writes = OutcomeWrites::default();
        for branch in branches {
            let mut next = Some(branch);
            while let Some(def) = next {
                match &*def.effect {
                    Effect::PutCounter {
                        target: TargetFilter::SelfRef,
                        ..
                    } => {
                        writes.objects.insert(source);
                    }
                    Effect::Token { .. } => writes.creates = true,
                    _ => return None,
                }
                next = def.sub_ability.as_deref();
            }
        }
        Some(writes)
    }
}

/// CR 705.1 + CR 706.1: the outcome branches of a coin flip or die roll; none for any other
/// effect.
fn outcome_branches(
    effect: &crate::types::ability::Effect,
) -> Vec<&crate::types::ability::AbilityDefinition> {
    use crate::types::ability::Effect;
    match effect {
        Effect::FlipCoins {
            win_effect,
            lose_effect,
            ..
        } => win_effect.iter().chain(lose_effect).map(|b| &**b).collect(),
        Effect::RollDie { results, .. } => results.iter().map(|b| &*b.effect).collect(),
        _ => Vec::new(),
    }
}

/// CR 603.5 + CR 115.1 + CR 608.2d: whether `def`, resolved for `source` under `controller`,
/// names a choice: an optional action, a target, a mode or a chosen object.
fn outcome_names_choice(
    def: &crate::types::ability::AbilityDefinition,
    source: ObjectId,
    controller: PlayerId,
) -> bool {
    let resolved = crate::game::ability_utils::build_resolved_from_def(def, source, controller);
    crate::game::resolution_prompt::chain_names_choice(&resolved)
        || crate::game::ability_utils::find_first_target_filter_in_chain(&resolved).is_some()
}

/// CR 706.2 + CR 705.1: the outcomes of `effect`, resolved for `source` under `controller`,
/// whose branch names a choice. A branch reads the modified result (CR 706.2), which the effect
/// alone does not fix, so a modified die one of whose branches names a choice opens it on every
/// natural.
fn branch_choice_outcomes(
    effect: &crate::types::ability::Effect,
    source: ObjectId,
    controller: PlayerId,
) -> Vec<DrawnResult> {
    use crate::types::ability::{CoinFlipResult, Effect};
    let names = |def: &crate::types::ability::AbilityDefinition| {
        outcome_names_choice(def, source, controller)
    };
    match effect {
        Effect::RollDie {
            sides,
            results,
            modifier,
            ..
        } => {
            let sides = *sides;
            let naturals: Vec<u8> = if modifier.is_some() {
                if results.iter().any(|branch| names(&branch.effect)) {
                    (1..=sides).collect()
                } else {
                    Vec::new()
                }
            } else {
                results
                    .iter()
                    .filter(|branch| names(&branch.effect))
                    .flat_map(|branch| branch.min.max(1)..=branch.max.min(sides))
                    .collect()
            };
            naturals
                .into_iter()
                .map(|natural| DrawnResult::Die { sides, natural })
                .collect()
        }
        Effect::FlipCoins {
            win_effect,
            lose_effect,
            ..
        } => [
            (CoinFlipResult::Won, win_effect),
            (CoinFlipResult::Lost, lose_effect),
        ]
        .into_iter()
        .filter(|(_, branch)| branch.as_deref().is_some_and(names))
        .map(|(result, _)| DrawnResult::Coin(result))
        .collect(),
        _ => Vec::new(),
    }
}

/// CR 706.2 + CR 705.1: the drawn result a die roll with a numerical result or a coin flip
/// shows.
fn drawn_result(event: &GameEvent) -> Option<DrawnResult> {
    match event {
        GameEvent::DieRolled {
            sides,
            result: Some(natural),
            ..
        } => Some(DrawnResult::Die {
            sides: *sides,
            natural: *natural,
        }),
        GameEvent::CoinFlipped { won, .. } => Some(DrawnResult::Coin(
            crate::types::ability::CoinFlipResult::from_won(*won),
        )),
        _ => None,
    }
}

/// CR 603.5: whether the outcome-keyed trigger `def`, on `source` under `controller`, names a
/// choice through its execute.
fn keyed_names_choice(
    def: &crate::types::ability::TriggerDefinition,
    source: ObjectId,
    controller: PlayerId,
) -> bool {
    (def.execute.as_deref())
        .is_some_and(|execute| outcome_names_choice(execute, source, controller))
}

/// CR 119 + CR 122.1 + CR 400.1: what of a player a random outcome could feed.
type PlayerMarks = (
    i32,
    im::Vector<ObjectId>,
    im::Vector<ObjectId>,
    im::Vector<ObjectId>,
    u32,
);

fn player_marks(state: &GameState) -> Vec<PlayerMarks> {
    state
        .players
        .iter()
        .map(|p| {
            (
                p.life,
                p.hand.clone(),
                p.library.clone(),
                p.graveyard.clone(),
                p.poison_counters,
            )
        })
        .collect()
}

impl BeforeStep {
    fn of(state: &GameState) -> Self {
        let ability = state
            .resolving_stack_entry
            .as_ref()
            .or_else(|| state.stack.back())
            .and_then(|entry| entry.ability());
        BeforeStep {
            objects: state.objects.clone(),
            players: player_marks(state),
            resolving: ability.and_then(|ability| ability.trigger_definition_ref.clone()),
            can_write: ability
                .and_then(|ability| OutcomeWrites::of(&ability.effect, ability.source_id)),
            branch_choices: ability.map_or_else(Vec::new, |ability| {
                branch_choice_outcomes(&ability.effect, ability.source_id, ability.controller)
            }),
        }
    }
}

impl OutcomeRecord {
    /// The replay passed the period's frame.
    fn came_round(&mut self) {
        self.period_drawing_steps = 0;
    }

    /// Notes the step from `before` to `after`, which drew `drawn` outcomes and emitted `events`.
    fn note(&mut self, before: BeforeStep, after: &GameState, drawn: u64, events: &[GameEvent]) {
        let fed_a_player = before.players != player_marks(after);
        if drawn > 0 {
            self.kept += drawn;
            self.period_drawing_steps += 1;
            let keyed = keyed_triggers(after, events);
            // CR 603.5 + CR 104.4b: an outcome the replay did not draw may still open a choice.
            let keyed_choices = possible_outcomes(events).into_iter().filter(|outcome| {
                keyed.firing.iter().any(|(source, def)| {
                    keyed_names_choice(def, source.id, source.controller)
                        && crate::analysis::resource::trigger_fires_on(
                            after,
                            source,
                            def,
                            std::slice::from_ref(outcome),
                        )
                })
            });
            for choice in (before.branch_choices.iter().copied())
                .chain(keyed_choices.filter_map(|outcome| drawn_result(&outcome)))
            {
                if !self.choices.contains(&choice) {
                    self.choices.push(choice);
                }
            }
            // One forced outcome holds every draw of its kind, so it cannot stand for several dice
            // or coins shown at once or drawn in two steps of one period, and a planar roll has no
            // numerical result to force (CR 706.7).
            let shown = events
                .iter()
                .filter(|event| {
                    matches!(
                        event,
                        GameEvent::DieRolled { .. } | GameEvent::CoinFlipped { .. }
                    )
                })
                .count();
            self.unforceable |= shown > 1
                || self.period_drawing_steps > 1
                || events.iter().any(|event| {
                    matches!(
                        event,
                        GameEvent::DieRolled { result: None, .. }
                            | GameEvent::PlanarDieRolled { .. }
                    )
                });
            let wrote = Written::of_step(&before.objects, after);
            if let Some(lifetime) = &mut self.lifetime {
                // A sampled outcome is one of many: the subject is what any outcome can write,
                // and a trigger keyed on the outcome that fires on any result reads every one
                // (CR 603.2).
                lifetime.escaped |= fed_a_player
                    || !matches!(after.waiting_for, WaitingFor::Priority { .. })
                    || before
                        .can_write
                        .as_ref()
                        .is_none_or(|can| can.creates && wrote.created.is_empty())
                    || !keyed.firing.is_empty();
                lifetime.authors.extend(before.resolving.clone());
                lifetime.refused.extend(keyed.refused);
                if !lifetime.second_cycle {
                    let derived = before.can_write.iter().flat_map(|can| can.objects.iter());
                    let ids: BTreeSet<ObjectId> = wrote
                        .objects()
                        .into_iter()
                        .chain(derived.copied())
                        .collect();
                    for id in ids {
                        if let Some(object) = after.objects.get(&id) {
                            if !lifetime.first.contains(&(id, object.zone)) {
                                lifetime.first.push((id, object.zone));
                            }
                        }
                    }
                }
            }
            self.written.extend(&wrote);
        } else if let Some(lifetime) = &mut self.lifetime {
            let moved: Vec<ObjectId> = events
                .iter()
                .filter_map(|event| match event {
                    GameEvent::ZoneChanged {
                        object_id,
                        from: Some(from),
                        ..
                    } if lifetime.first.contains(&(*object_id, *from))
                        && !lifetime.left.contains(object_id) =>
                    {
                        Some(*object_id)
                    }
                    _ => None,
                })
                .collect();
            if !moved.is_empty() {
                lifetime.escaped |= fed_a_player;
                lifetime.authors.extend(before.resolving);
                lifetime.left.extend(moved);
            }
        }
        if let Some(lifetime) = &mut self.lifetime {
            if matches!(after.waiting_for, WaitingFor::Priority { .. }) && lifetime.holds(after) {
                lifetime.frames.push(after.clone());
            }
        }
    }

    /// CR 400.7 + CR 111.7 + CR 704.5d + CR 603.2: the certificate, when every object the first
    /// cycle wrote leaves the zone it was written in again in the second cycle, whose `events`
    /// end at `end`, and no surface but its authors' reads one while it is there.
    fn certificate(&self, end: &GameState, events: &[GameEvent]) -> Option<OutcomeCertificate> {
        let lifetime = self.lifetime.as_ref()?;
        let leaves = lifetime.first.iter().all(|&(id, zone)| {
            !end.objects.contains_key(&id)
                || events.iter().any(|event| {
                    matches!(event, GameEvent::ZoneChanged { object_id, from: Some(from), .. }
                        if *object_id == id && *from == zone)
                })
        });
        // CR 603.2 + CR 603.4: a keyed trigger refused on every outcome never triggers in the
        // period, so neither its condition nor its execute reads a written object.
        let skip: Vec<crate::types::ability::TriggerDefinitionRef> = lifetime
            .authors
            .iter()
            .chain(&lifetime.refused)
            .cloned()
            .collect();
        let unread = || {
            lifetime.frames.iter().all(|frame| {
                lifetime
                    .first
                    .iter()
                    .filter(|(id, zone)| frame.objects.get(id).is_some_and(|o| o.zone == *zone))
                    .all(|(id, _)| {
                        !crate::analysis::resource::written_member_read(frame, *id, &skip)
                    })
            })
        };
        (!lifetime.first.is_empty() && !lifetime.escaped && leaves && unread()).then(|| {
            OutcomeCertificate {
                written: self.written.clone(),
            }
        })
    }
}

/// The triggers keyed on a coin flip or die roll functioning at a step's end: those that fire on
/// some outcome its draws could have shown, and those that fire on none.
struct KeyedTriggers<'a> {
    firing: Vec<(
        &'a crate::game::game_object::GameObject,
        &'a crate::types::ability::TriggerDefinition,
    )>,
    refused: Vec<crate::types::ability::TriggerDefinitionRef>,
}

/// CR 603.2 + CR 705.1 + CR 706.1: each trigger functioning at `after` keyed on a coin flip or
/// die roll, asked whether it fires on any outcome the draws in `events` could have shown.
fn keyed_triggers<'a>(after: &'a GameState, events: &[GameEvent]) -> KeyedTriggers<'a> {
    use crate::types::TriggerMode;
    let outcomes = possible_outcomes(events);
    let mut keyed = KeyedTriggers {
        firing: Vec::new(),
        refused: Vec::new(),
    };
    for obj in after.objects.values() {
        for active in crate::game::functioning_abilities::active_trigger_definitions(after, obj) {
            let def = active.definition;
            if !matches!(
                def.mode,
                TriggerMode::RolledDie | TriggerMode::RolledDieOnce | TriggerMode::FlippedCoin
            ) || !crate::game::triggers::trigger_definition_functions_in_zone(def, obj.zone)
            {
                continue;
            }
            if crate::analysis::resource::trigger_fires_on(after, obj, def, &outcomes) {
                keyed.firing.push((obj, def));
            } else {
                keyed.refused.push(active.definition_ref);
            }
        }
    }
    keyed
}

/// CR 706.1a + CR 705.2 + CR 705.3: Possible events for the draws: each numbered die face,
/// either result of a called flip, or either face of an uncalled flip. An uncalled flip with
/// an indicated result only has that outcome. A planar roll has no numerical face (CR 706.7).
fn possible_outcomes(events: &[GameEvent]) -> Vec<GameEvent> {
    events
        .iter()
        .flat_map(|event| match event {
            GameEvent::DieRolled {
                player_id,
                sides,
                result: Some(_),
                pre_entry_source,
            } => (1..=*sides)
                .map(|face| GameEvent::DieRolled {
                    player_id: *player_id,
                    sides: *sides,
                    result: Some(face),
                    pre_entry_source: *pre_entry_source,
                })
                .collect(),
            GameEvent::DieRolled { result: None, .. } => vec![event.clone()],
            GameEvent::CoinFlipped {
                reading:
                    Some(CoinFlipReading::FaceOnly {
                        result: Some(_), ..
                    }),
                ..
            } => vec![event.clone()],
            GameEvent::CoinFlipped {
                player_id, reading, ..
            } => {
                let call = match reading {
                    Some(CoinFlipReading::Called { .. }) => Some(CoinFlipCall::Called),
                    Some(CoinFlipReading::FaceOnly { .. }) => Some(CoinFlipCall::FaceOnly),
                    None => None,
                };
                [true, false]
                    .into_iter()
                    .map(|won| GameEvent::CoinFlipped {
                        player_id: *player_id,
                        won,
                        reading: call.map(|call| CoinFlipReading::from_outcome(call, won, None)),
                    })
                    .collect()
            }
            _ => Vec::new(),
        })
        .collect()
}

thread_local! {
    /// While outcomes are admitted: what the replays' outcomes kept and wrote.
    static OUTCOMES: std::cell::RefCell<Option<OutcomeRecord>> =
        const { std::cell::RefCell::new(None) };
}

/// CR 705.1 + CR 706.1 + CR 104.4b: while held, a replayed coin flip or die roll is kept as the
/// period's randomness instead of refused, and what it writes is recorded.
#[must_use]
struct OutcomesAdmitted(Option<OutcomeRecord>);

impl OutcomesAdmitted {
    fn enter() -> Self {
        OutcomesAdmitted(OUTCOMES.with(|record| record.replace(Some(OutcomeRecord::default()))))
    }

    /// Enters a guard only where outcomes are already admitted, to read its replays' own writes.
    fn nested() -> Option<Self> {
        outcomes_admitted().then(Self::enter)
    }

    fn with<T>(&self, read: impl FnOnce(&mut OutcomeRecord) -> T) -> T {
        OUTCOMES.with(|record| {
            read(
                record
                    .borrow_mut()
                    .as_mut()
                    .expect("a held guard keeps a record"),
            )
        })
    }

    /// Whether a replay kept an outcome since this guard was entered.
    fn kept(&self) -> bool {
        self.with(|record| record.kept > 0)
    }

    /// The outcomes of draws kept since this guard was entered that open a named choice, and
    /// whether the replay showed what no one forced outcome reproduces.
    fn choices(&self) -> (Vec<DrawnResult>, bool) {
        self.with(|record| (record.choices.clone(), record.unforceable))
    }

    /// What the replays wrote since this guard was entered.
    fn written(&self) -> Written {
        self.with(|record| record.written.clone())
    }

    /// Follows the first cycle's writes, for [`OutcomeRecord::certificate`].
    fn follow_writes(&self) {
        self.with(|record| record.lifetime = Some(Lifetime::default()));
    }

    fn second_cycle(&self) {
        self.with(|record| {
            if let Some(lifetime) = &mut record.lifetime {
                lifetime.second_cycle = true;
            }
        });
    }

    fn certificate(&self, end: &GameState, events: &[GameEvent]) -> Option<OutcomeCertificate> {
        self.with(|record| record.certificate(end, events))
    }
}

impl Drop for OutcomesAdmitted {
    fn drop(&mut self) {
        OUTCOMES.with(|record| {
            let inner = record.replace(self.0.take());
            if let (Some(inner), Some(outer)) = (inner, record.borrow_mut().as_mut()) {
                outer.kept += inner.kept;
                for choice in inner.choices {
                    if !outer.choices.contains(&choice) {
                        outer.choices.push(choice);
                    }
                }
                outer.unforceable |= inner.unforceable;
                outer.written.extend(&inner.written);
            }
        });
    }
}

fn outcomes_admitted() -> bool {
    OUTCOMES.with(|record| record.borrow().is_some())
}

/// Runs `f` with a fresh outcome record where outcomes are admitted, restoring the held record
/// after.
fn with_outcomes_set_aside<R>(f: impl FnOnce() -> R) -> R {
    let held = OUTCOMES.with(|record| {
        let fresh = record.borrow().is_some().then(OutcomeRecord::default);
        record.replace(fresh)
    });
    let out = f();
    OUTCOMES.with(|record| *record.borrow_mut() = held);
    out
}

thread_local! {
    /// While a forced-outcome proof runs: the result every draw of its kind shows.
    static FORCED_DRAW: std::cell::Cell<Option<DrawnResult>> = const { std::cell::Cell::new(None) };
}

/// CR 706.2 + CR 705.1: while held, every die of the held result's sides shows its natural, or
/// every coin its result.
#[must_use]
struct ForcedDraw(Option<DrawnResult>);

impl ForcedDraw {
    fn enter(drawn: DrawnResult) -> Self {
        ForcedDraw(FORCED_DRAW.with(|slot| slot.replace(Some(drawn))))
    }
}

impl Drop for ForcedDraw {
    fn drop(&mut self) {
        FORCED_DRAW.with(|slot| slot.set(self.0));
    }
}

/// CR 706.2: the natural a held forced outcome gives a die of `sides` sides.
pub(crate) fn forced_natural(sides: u8) -> Option<u8> {
    match FORCED_DRAW.with(std::cell::Cell::get)? {
        DrawnResult::Die {
            sides: held,
            natural,
        } => (held == sides).then_some(natural),
        DrawnResult::Coin(_) => None,
    }
}

/// CR 705.1: the result a held forced outcome gives a coin.
pub(crate) fn forced_coin() -> Option<crate::types::ability::CoinFlipResult> {
    match FORCED_DRAW.with(std::cell::Cell::get)? {
        DrawnResult::Coin(result) => Some(result),
        DrawnResult::Die { .. } => None,
    }
}

/// Where a repetition makes a payment.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
struct PaymentPlace {
    /// What is paid for; `None` names no object.
    source: Option<ObjectId>,
    payer: PlayerId,
    /// The turns the repetition began before it.
    turns: u32,
    /// The payments the repetition made for the same before it in that turn.
    paid: usize,
    /// The mana abilities activated since the last payment in the same action.
    activated: usize,
}

/// CR 400.7: the ids a payment names that a repetition mints anew ([`minted_range`]).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
struct Minted {
    since: u64,
    repetition_since: u64,
    /// The object-id counter when the payment was made.
    next: u64,
}

/// CR 733.2a: an automatic payment's taps, and the pool it made them over.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct PaymentTaps {
    place: PaymentPlace,
    minted: Minted,
    cost: ManaCost,
    held: ManaPool,
    taps: AutoTaps,
}

/// CR 733.2a: the mana a payment spent.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct PaymentMana {
    place: PaymentPlace,
    minted: Minted,
    /// CR 106.3: each unit with the name of what made it, where the pool knows it.
    spent: Vec<(ManaUnit, Option<String>)>,
}

impl PaymentMana {
    fn named(&self) -> impl Iterator<Item = (&ManaUnit, Option<&str>)> {
        (self.spent.iter()).map(|(unit, name)| (unit, name.as_deref()))
    }
}

/// CR 733.2a + CR 733.2c: the payments a repetition repeats: for a run's first one those that were
/// shown, for each later one the first's.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct Payments {
    taps: Vec<PaymentTaps>,
    mana: Vec<PaymentMana>,
}

/// The repetition replayed on this thread, or the player's action made on it: where it began, the
/// payments it makes, and those it repeats.
struct Paying {
    journal: usize,
    turn: u32,
    /// Where the action under way began: its turn and the journal's length.
    action: (u32, usize),
    next_object_id: u64,
    made: Payments,
    repeats: std::sync::Arc<Payments>,
    /// Whether the run's later repetitions repeat this one.
    first: bool,
}

thread_local! {
    static PAYING: std::cell::RefCell<Option<Paying>> = const { std::cell::RefCell::new(None) };
}

/// Held while one repetition is replayed or one of the player's actions made.
#[must_use]
pub(crate) struct RepetitionPayments(Option<Paying>);

impl RepetitionPayments {
    /// `items` replayed from `replay`.
    fn enter(replay: &GameState, end: &FrameEnd, items: &[PeriodItem]) -> Self {
        let repeats = end.payments.borrow().clone();
        Self(PAYING.replace(Some(Paying::of(
            replay,
            repeats.is_none(),
            repeats.unwrap_or_else(|| Payments::shown(items).into()),
        ))))
    }

    /// A player's action on `state`, whose payments [`paid_in_action`] reads.
    pub(crate) fn in_action(state: &GameState) -> Self {
        Self(PAYING.replace(Some(Paying::of(state, true, Default::default()))))
    }

    /// The run's first repetition came round at `replay`: `end`'s later ones repeat its payments.
    fn came_round(self, replay: &GameState, end: &FrameEnd) {
        let paying = PAYING.take();
        if let Some(Paying {
            next_object_id,
            made,
            first: true,
            ..
        }) = paying
        {
            let since = (next_object_id * 2).saturating_sub(replay.next_object_id);
            *end.payments.borrow_mut() = Some(made.minted_in(since, since).into());
        }
    }
}

impl Drop for RepetitionPayments {
    fn drop(&mut self) {
        PAYING.set(self.0.take());
    }
}

/// An action of the repetition being replayed begins at `replay`.
fn begin_step(replay: &GameState) {
    PAYING.with_borrow_mut(|paying| {
        if let Some(paying) = paying {
            paying.action = (
                replay.turn_number,
                replay.resolved_rules_journal.entries().len(),
            );
        }
    });
}

/// CR 601.2h: the payments the player's action under way made for good on `state`, each `turns` the
/// turn it was made in.
pub(crate) fn paid_in_action(state: &GameState) -> Payments {
    PAYING.with_borrow_mut(|paying| {
        let Some(paying) = paying else {
            return Payments::default();
        };
        let mut made = std::mem::take(&mut paying.made);
        let stands =
            |place: &PaymentPlace| place.paid < paying.place(state, place.payer, place.source).paid;
        made.taps.retain(|made| stands(&made.place));
        made.mana.retain(|made| stands(&made.place));
        for place in made.places() {
            place.turns += paying.turn;
        }
        made
    })
}

impl Paying {
    fn of(state: &GameState, first: bool, repeats: std::sync::Arc<Payments>) -> Self {
        let journal = state.resolved_rules_journal.entries().len();
        Self {
            journal,
            turn: state.turn_number,
            action: (state.turn_number, journal),
            next_object_id: state.next_object_id,
            made: Payments::default(),
            repeats,
            first,
        }
    }

    /// The payment for `source` that `payer` makes next at `state`.
    fn place(&self, state: &GameState, payer: PlayerId, source: Option<ObjectId>) -> PaymentPlace {
        let entries = state.resolved_rules_journal.entries();
        // The journal is emptied as a turn begins.
        let from = |(turn, at): (u32, usize)| if state.turn_number == turn { at } else { 0 };
        let (began, acted) = (from((self.turn, self.journal)), from(self.action));
        // A recipient that is gone is journaled as the payer.
        let source = source.filter(|id| state.objects.contains_key(id));
        let (mut paid, mut activated, mut since) = (0, 0, true);
        for (at, entry) in entries.iter().enumerate().skip(began).rev() {
            match (&entry.command, &entry.node) {
                (Some(ResolvedRulesCommand::ManaSpend(spend)), _) => {
                    since = false;
                    let same = source.is_none_or(|id| {
                        matches!(&spend.recipient, ManaPaymentRecipient::Object(object)
                            if object.object_id == id)
                    });
                    paid += usize::from(same && spend.payer == payer);
                }
                (None, RulesExecutionNodeRef::ActivatedMana(_)) => {
                    activated += usize::from(since && at >= acted);
                }
                _ => {}
            }
        }
        PaymentPlace {
            source,
            payer,
            turns: state.turn_number - self.turn,
            paid,
            activated,
        }
    }
}

impl Minted {
    fn at(state: &GameState) -> Self {
        Self {
            since: state.next_object_id,
            repetition_since: state.next_object_id,
            next: state.next_object_id,
        }
    }

    /// CR 400.7: `id` as `state` names it.
    fn rebound(&self, id: ObjectId, state: &GameState) -> ObjectId {
        rebound_minted(
            id,
            minted_range(id, state, self.since, self.repetition_since, self.next),
            state.next_object_id.wrapping_sub(self.next),
        )
    }
}

impl PaymentPlace {
    /// Whether the payment here, its ids minted in `minted`, is the one `state` makes at `place`.
    fn is(&self, minted: &Minted, place: &PaymentPlace, state: &GameState) -> bool {
        Self {
            source: self.source.map(|id| minted.rebound(id, state)),
            ..*self
        } == *place
    }

    /// Whether `other` is the same payment, apart from what was activated for it before.
    fn pays_with(&self, other: &PaymentPlace) -> bool {
        Self {
            activated: other.activated,
            ..*self
        } == *other
    }
}

impl Payments {
    pub(crate) fn is_empty(&self) -> bool {
        self.taps.is_empty() && self.mana.is_empty()
    }

    fn places(&mut self) -> impl Iterator<Item = &mut PaymentPlace> {
        (self.taps.iter_mut().map(|made| &mut made.place))
            .chain(self.mana.iter_mut().map(|made| &mut made.place))
    }

    /// The mana spent at `place`, which `state` makes its next payment at.
    fn spent_at(&self, place: &PaymentPlace, state: &GameState) -> Option<&PaymentMana> {
        (self.mana.iter()).find(|made| {
            PaymentPlace {
                activated: place.activated,
                ..made.place
            }
            .is(&made.minted, place, state)
        })
    }

    /// These payments, the ids a repetition mints anew starting at `since` and `repetition_since`.
    fn minted_in(&self, since: u64, repetition_since: u64) -> Self {
        let mut made = self.clone();
        let minted = (made.taps.iter_mut().map(|made| &mut made.minted))
            .chain(made.mana.iter_mut().map(|made| &mut made.minted));
        for minted in minted {
            (minted.since, minted.repetition_since) = (since, repetition_since);
        }
        made
    }

    /// CR 733.2a: the payments the plays and answers `items` were shown making, each at its place
    /// of the repetition.
    fn shown(items: &[PeriodItem]) -> Self {
        let mut shown = Self::default();
        #[expect(clippy::disallowed_methods, reason = "turns of the recorded period")]
        let began = (items.iter().flat_map(|item| &item.payments.mana))
            .map(|made| made.place.turns)
            .min();
        for item in items {
            let mut payments = item.payments.clone();
            for place in payments.places() {
                place.turns -= began.unwrap_or(place.turns);
                place.paid += (shown.mana.iter())
                    .filter(|made| {
                        PaymentPlace {
                            source: place.source.and(made.place.source),
                            paid: place.paid,
                            activated: place.activated,
                            ..made.place
                        } == *place
                    })
                    .count();
            }
            shown.taps.append(&mut payments.taps);
            shown.mana.append(&mut payments.mana);
        }
        shown
    }
}

/// CR 733.2a: what the repetition repeated activated for the payment of `cost` for `source` made at
/// this place of it, where `state` holds the mana it spent beside what those made.
pub(super) fn repeated_taps(
    state: &GameState,
    player: PlayerId,
    source: Option<ObjectId>,
    cost: &ManaCost,
) -> Option<AutoTaps> {
    PAYING.with_borrow(|paying| {
        let paying = paying.as_ref()?;
        let place = paying.place(state, player, source);
        let PaymentTaps {
            place: at,
            minted,
            held,
            taps,
            ..
        } = (paying.repeats.taps.iter())
            .find(|made| made.place.is(&made.minted, &place, state) && made.cost == *cost)?;
        let paid = (paying.repeats.mana.iter()).find(|made| made.place.pays_with(at))?;
        let pool = &state.players.iter().find(|p| p.id == player)?.mana_pool;
        let held = (paid.named()).filter(|(unit, _)| held.contains_pip(unit.pip_id));
        pool.alike(held)?;
        let mut taps = taps.clone();
        for tap in &mut taps.sources {
            tap.object_id = minted.rebound(tap.object_id, state);
        }
        taps.reserved = (taps.reserved.iter())
            .map(|id| minted.rebound(*id, state))
            .collect();
        Some(taps)
    })
}

/// CR 733.2a: the mana of `player`'s that the repetition repeated spent for `source` at this place
/// of it.
pub(super) fn repeated_mana(
    state: &GameState,
    player: PlayerId,
    source: Option<ObjectId>,
) -> Option<ManaPool> {
    PAYING.with_borrow(|paying| {
        let paying = paying.as_ref()?;
        let paid = (paying.repeats).spent_at(&paying.place(state, player, source), state)?;
        let pool = &state.players.iter().find(|p| p.id == player)?.mana_pool;
        pool.alike(paid.named())
    })
}

/// Notes what the payment of `cost` for `source` at `state` activates, in a first repetition.
pub(super) fn note_taps(
    state: &GameState,
    player: PlayerId,
    source: Option<ObjectId>,
    cost: &ManaCost,
    taps: AutoTaps,
) {
    PAYING.with_borrow_mut(|paying| {
        let Some(paying) = paying.as_mut().filter(|paying| paying.first) else {
            return;
        };
        let Some(payer) = state.players.iter().find(|p| p.id == player) else {
            return;
        };
        let place = paying.place(state, player, source);
        // A look ahead at a payment is made at its place, before the payment.
        paying.made.taps.retain(|made| made.place != place);
        paying.made.taps.push(PaymentTaps {
            place,
            minted: Minted::at(state),
            cost: cost.clone(),
            held: payer.mana_pool.clone(),
            taps,
        });
    });
}

/// CR 733.2a + CR 118.3a: `select`'s payment for `source` out of the mana the repetition repeated
/// spent at this place of it, or out of all of `player`'s where that is not there.
pub(super) fn select_repeated<E>(
    state: &GameState,
    player: PlayerId,
    source: Option<ObjectId>,
    select: impl Fn(&ManaPool) -> Result<(Vec<ManaUnit>, Vec<LifePayment>), E>,
) -> Result<(Vec<ManaUnit>, Vec<LifePayment>), E> {
    let pool = &(state.players.iter().find(|p| p.id == player))
        .expect("player exists")
        .mana_pool;
    let payment = match repeated_mana(state, player, source).map(|pool| select(&pool)) {
        Some(Ok(payment)) => payment,
        Some(Err(_)) | None => select(pool)?,
    };
    PAYING.with_borrow_mut(|paying| {
        if let Some(paying) = paying.as_mut().filter(|paying| paying.first) {
            let place = paying.place(state, player, source);
            paying.made.mana.retain(|made| made.place != place);
            paying.made.mana.push(PaymentMana {
                place,
                minted: Minted::at(state),
                spent: (payment.0.iter())
                    .map(|unit| {
                        let made = pool.source_when_made(unit);
                        (unit.clone(), made.map(|made| made.lki.name.clone()))
                    })
                    .collect(),
            });
        }
    });
    Ok(payment)
}

/// Upper bound on the actions one replayed cycle may take.
const CYCLE_BEATS: usize = 512;

/// Applies one action, refusing a random outcome drawn by it (CR 733.2a) unless outcomes are
/// admitted; its events are appended to `events`.
fn step(
    replay: &mut GameState,
    seat: PlayerId,
    action: GameAction,
    rejected: OfferRefusal,
    events: &mut Vec<GameEvent>,
) -> Result<(), OfferRefusal> {
    begin_step(replay);
    let outcomes = replay.rng.outcome_draws();
    let before = outcomes_admitted().then(|| BeforeStep::of(replay));
    let from = events.len();
    events.extend(
        apply_for_seat_with_mode(replay, seat, action, PublicFinalizeMode::RulesOnly)
            .map_err(|error| match error {
                crate::game::engine::EngineError::LifeChangeUnrepresentable { player } => {
                    OfferRefusal::LifeChangeUnrepresentable { player }
                }
                _ => rejected,
            })?
            .events,
    );
    close_ended_search_window(replay);
    let drawn = replay.rng.outcome_draws() - outcomes;
    let Some(before) = before else {
        return if drawn > 0 {
            Err(OfferRefusal::UnpredictableOutcome {
                source: OutcomeSource::Random,
            })
        } else {
            Ok(())
        };
    };
    OUTCOMES.with(|record| {
        if let Some(record) = record.borrow_mut().as_mut() {
            record.note(before, replay, drawn, &events[from..]);
        }
    });
    Ok(())
}

/// CR 701.23a: a view's search window whose search ended without a shuffle closes after the
/// action that ended it.
fn close_ended_search_window(replay: &mut GameState) {
    let Some(viewer) = (replay.library_search_memory.as_deref()).and_then(|memory| memory.open)
    else {
        return;
    };
    if replay.active_library_searches.get(&viewer).is_none() {
        crate::game::visibility::close_search_window(replay, viewer);
    }
}

/// CR 733.2a + CR 401.2: what a replayed cycle in a view has seen of its holder's own library.
#[derive(Default)]
struct SearchWatch {
    /// The holder's search window opened.
    windowed: bool,
    /// A card of the holder's library was shown to some seat outside a window.
    shown: bool,
}

impl SearchWatch {
    /// Refuses once the holder's library was searched without a window and the period's recorded
    /// answer at that search names a card, or a window's held shuffle met a card of that library
    /// shown to a seat.
    fn observe(
        &mut self,
        replay: &mut GameState,
        holder: PlayerId,
        items: &[PeriodItem],
        done: &[bool],
    ) -> Result<(), OfferRefusal> {
        let refused = Err(OfferRefusal::UnpredictableOutcome {
            source: OutcomeSource::HiddenCard,
        });
        let noted = (replay.library_search_memory.as_deref_mut())
            .is_some_and(|memory| memory.originals.is_some() && memory.unwindowed.remove(&holder));
        if noted {
            let recorded = pending_answers(items, done).and_then(|mut pending| {
                pending.find(|&at| !done[at] && items[at].searched_library == Some(holder))
            });
            // CR 733.2a: the holder cannot predict the pool their fixed pick rests on.
            if recorded.is_some_and(|at| {
                matches!(&items[at].action, GameAction::SelectCards { cards } if !cards.is_empty())
            }) {
                return refused;
            }
        }
        let Some(memory) = replay.library_search_memory.as_deref() else {
            return Ok(());
        };
        let Some(originals) = &memory.originals else {
            return Ok(());
        };
        if memory.open == Some(holder) {
            self.windowed = true;
        } else if !self.shown && !originals.is_empty() {
            let library = replay.library_of(holder);
            let revealed = crate::game::derived::continuously_revealed_cards(replay);
            self.shown = library.iter().any(|id| revealed.contains(id))
                || seats(replay).into_iter().any(|seat| {
                    let hidden = crate::game::visibility::hidden_from(replay, seat);
                    library.iter().any(|id| !hidden.contains(id))
                });
        }
        if self.windowed && self.shown {
            return refused;
        }
        Ok(())
    }
}

/// CR 601.2h + CR 702.51a: pays a cast's mana payment with the convoke tap set the live board
/// offers, in the detection replay's fodder-first order; how many creatures it tapped, or `None`
/// when this prompt is not such a payment.
fn rebind_convoke(
    replay: &mut GameState,
    events: &mut Vec<GameEvent>,
) -> Result<Option<usize>, OfferRefusal> {
    let (WaitingFor::ManaPayment { player, .. }, Some(pending)) =
        (&replay.waiting_for, replay.pending_cast.as_ref())
    else {
        return Ok(None);
    };
    let player = *player;
    let Some(taps) = select_convoke_taps(
        replay,
        player,
        &pending.cost,
        ConvokeTapOrder::DetectionFodderFirst,
    ) else {
        return Ok(None);
    };
    let before = replay.clone();
    let recorded = events.len();
    let tapped = taps.len();
    for (object_id, mana_type) in taps {
        let tapped = step(
            replay,
            player,
            GameAction::TapForConvoke {
                object_id,
                mana_type,
            },
            OfferRefusal::UnanswerablePrompt,
            events,
        );
        match tapped {
            Ok(()) => {}
            Err(OfferRefusal::UnanswerablePrompt) => {
                *replay = before;
                events.truncate(recorded);
                return Ok(None);
            }
            Err(refusal) => return Err(refusal),
        }
    }
    Ok(Some(tapped))
}

/// CR 400.7 + CR 601.2h + CR 514.1 + CR 701.23a: a recorded cost, cleanup-discard or search
/// selection whose objects the prompt does not offer, with each such object replaced by an unused
/// offered object of the same name; `rebound` is the recorded selection with the objects minted in
/// the period already replaced, and `chosen` the name each recorded object had when it was chosen.
fn rebind_cost_selection(
    recorded: &GameAction,
    rebound: GameAction,
    chosen: &[String],
    replay: &GameState,
) -> GameAction {
    let (
        GameAction::SelectCards { cards: original },
        GameAction::SelectCards { cards },
        WaitingFor::PayCost { choices, .. }
        | WaitingFor::DiscardToHandSize { cards: choices, .. }
        | WaitingFor::SearchChoice { cards: choices, .. },
    ) = (recorded, &rebound, &replay.waiting_for)
    else {
        return rebound;
    };
    let name = |id: &ObjectId| replay.objects.get(id).map(|object| object.name.as_str());
    let mut unused: Vec<ObjectId> = choices
        .iter()
        .filter(|id| !cards.contains(id))
        .copied()
        .collect();
    let mut rebound_cards = Vec::with_capacity(cards.len());
    for (index, (id, original)) in cards.iter().zip(original).enumerate() {
        if choices.contains(id) {
            rebound_cards.push(*id);
            continue;
        }
        let Some(printed) = name(id)
            .or_else(|| name(original))
            .or_else(|| chosen.get(index).map(String::as_str))
        else {
            return rebound;
        };
        let Some(at) = unused.iter().position(|other| name(other) == Some(printed)) else {
            return rebound;
        };
        rebound_cards.push(unused.swap_remove(at));
    }
    GameAction::SelectCards {
        cards: rebound_cards,
    }
}

/// CR 701.23h + CR 733.2a: for each card `recorded` names, the first of `picks` in `library` with
/// that card's name and not already chosen; `None` when a name has none.
fn dialogue_selection(
    recorded: &[ObjectId],
    chosen: &[String],
    picks: &[ObjectId],
    library: &im::Vector<ObjectId>,
    replay: &GameState,
) -> Option<Vec<ObjectId>> {
    let name = |id: &ObjectId| replay.objects.get(id).map(|object| object.name.as_str());
    let mut selection: Vec<ObjectId> = Vec::with_capacity(recorded.len());
    for (index, id) in recorded.iter().enumerate() {
        let printed = name(id).or_else(|| chosen.get(index).map(String::as_str))?;
        let pick = picks.iter().copied().find(|pick| {
            library.contains(pick) && name(pick) == Some(printed) && !selection.contains(pick)
        })?;
        selection.push(pick);
    }
    Some(selection)
}

/// One replayed cycle from `replay`'s current state; the source of each triggered ability it
/// resolved, in order. `frames`, when given, collects every priority frame the cycle passes, and
/// `events` collects every event its actions emit.
fn replay_cycle(
    replay: &mut GameState,
    items: &[PeriodItem],
    end: &FrameEnd,
    choices: &mut Vec<PinnedDecision>,
    frames: Option<&mut Vec<GameState>>,
    events: &mut Vec<GameEvent>,
) -> Result<Vec<String>, OfferRefusal> {
    replay_cycle_ordered(replay, items, end, choices, frames, events, None, None)
}

/// A declaration's pins and the repetition index they answer at.
type Declared<'a> = Option<(&'a DecisionTemplate, u32)>;

/// An occurrence and its rank among the equal occurrences at one ordering point, in prompt order.
pub type Label = (Occurrence, usize);

/// CR 603.2c: labels `occurrences` by their rank among equal ones, so equal occurrences stay
/// distinct triggered abilities to order.
fn ranked(occurrences: Vec<Occurrence>) -> Vec<Label> {
    let mut labels: Vec<Label> = Vec::with_capacity(occurrences.len());
    for occurrence in occurrences {
        let rank = labels
            .iter()
            .filter(|(seen, _)| *seen == occurrence)
            .count();
        labels.push((occurrence, rank));
    }
    labels
}

/// CR 603.3b: the occurrences the ordering prompt at `replay` asks about, in prompt order.
pub(crate) fn point_labels(replay: &GameState) -> Option<Vec<Label>> {
    let WaitingFor::OrderTriggers { triggers, .. } = &replay.waiting_for else {
        return None;
    };
    let group = replay
        .pending_trigger_order
        .as_ref()?
        .groups
        .iter()
        .find(|group| !group.ordered)?;
    let occurrences = triggers
        .iter()
        .zip(&group.triggers)
        .map(|(summary, context)| {
            Occurrence::of(&summary.source_name, context.pending.description.as_ref())
        })
        .collect();
    Some(ranked(occurrences))
}

/// CR 603.3b: the labels of an ordering prompt's `triggers`, in prompt order.
pub(crate) fn summary_labels(
    triggers: &[crate::types::game_state::PendingTriggerSummary],
) -> Vec<Label> {
    ranked(
        triggers
            .iter()
            .map(|summary| Occurrence::of(&summary.source_name, Some(&summary.description)))
            .collect(),
    )
}

/// CR 603.3b: the triggers `order` places at the ordering prompt at `state`, in the order it
/// places them.
pub(crate) fn ordered_labels(state: &GameState, order: &[usize]) -> Option<Vec<Label>> {
    let labels = point_labels(state)?;
    order.iter().map(|&at| labels.get(at).cloned()).collect()
}

/// CR 603.3b + CR 733.2a: at a grown prompt, one holding every trigger `recorded` placed and more,
/// the prompt indices that keep the record's order. `None` at any other prompt, which the recorded
/// indices answer.
// CR 603.2c: an event with several occurrences triggers an ability once for each, so a prompt
// holding the record several times over is ordered as that many recorded prompts in turn; what
// is left of a class follows the last the record placed of it, and an unrecorded class is last.
pub(crate) fn grown_order(recorded: &[Label], prompt: &[Label]) -> Option<Vec<usize>> {
    if prompt.len() <= recorded.len() || !recorded.iter().all(|label| prompt.contains(label)) {
        return None;
    }
    let held = |labels: &[Label], class: &Occurrence| {
        labels.iter().filter(|(held, _)| held == class).count()
    };
    let records = (recorded.iter())
        .map(|(class, _)| held(prompt, class) / held(recorded, class))
        .fold(prompt.len(), usize::min);
    let mut order: Vec<Label> = Vec::with_capacity(prompt.len());
    for record in 1..=records {
        for (at, (class, rank)) in recorded.iter().enumerate() {
            let each = held(recorded, class);
            order.push((class.clone(), (record - 1) * each + rank));
            let placed = recorded[..=at].iter().filter(|(c, _)| c == class).count();
            if record == records && placed == each {
                let held = prompt.iter().filter(|(c, _)| c == class);
                order.extend(held.filter(|(_, rank)| *rank >= records * each).cloned());
            }
        }
    }
    let unrecorded = |(class, _): &&Label| held(recorded, class) == 0;
    order.extend(prompt.iter().filter(unrecorded).cloned());
    order_indices(prompt, &order)
}

/// The prompt index of each label of `order`, an order of the prompt's `labels`.
fn order_indices(labels: &[Label], order: &[Label]) -> Option<Vec<usize>> {
    let mut used = vec![false; labels.len()];
    order
        .iter()
        .map(|label| {
            let at = (0..labels.len()).find(|&i| !used[i] && labels[i] == *label)?;
            used[at] = true;
            Some(at)
        })
        .collect()
}

/// CR 603.3b: the triggers the ordering prompt at `replay` asks about, in prompt order, keyed by
/// the engine's trigger identity (`triggers::normalize_ability_identity`).
fn order_keys(replay: &GameState) -> Option<Vec<OrderKey>> {
    let group = replay
        .pending_trigger_order
        .as_ref()?
        .groups
        .iter()
        .find(|group| !group.ordered)?;
    let mut keys: Vec<OrderKey> = Vec::with_capacity(group.triggers.len());
    for context in &group.triggers {
        let mut ability = context.pending.ability.clone();
        crate::game::triggers::normalize_ability_identity(&mut ability);
        let identity = (context.pending.source_id, ability);
        let rank = keys.iter().filter(|(seen, _)| *seen == identity).count();
        keys.push((identity, rank));
    }
    Some(keys)
}

/// CR 603.3b + CR 733.2a: the ordering prompt at `replay`, past the record, answered with an order
/// the record made. With no departure the same triggers meet the same choice, so only a recorded
/// order naming every trigger the prompt asks about answers it, consuming no recorded answer.
/// After a departure, the record's order of the triggers that remain answers it, consuming the
/// recorded order it stands for; printed order where the record orders none of them.
fn related_order(
    replay: &GameState,
    end: &FrameEnd,
    items: &[PeriodItem],
    done: &mut [bool],
) -> Option<GameAction> {
    if !matches!(replay.waiting_for, WaitingFor::OrderTriggers { .. }) {
        return None;
    }
    let keys = order_keys(replay)?;
    let related = end.related.borrow();
    if !end.departed(replay) {
        return covering_order(&keys, &related).map(|order| GameAction::OrderTriggers { order });
    }
    let order = match related
        .iter()
        .find(|order| order.iter().any(|key| keys.contains(key)))
    {
        Some(recorded) => recorded
            .iter()
            .filter(|key| keys.contains(key))
            .chain(keys.iter().filter(|key| !recorded.contains(key)))
            .filter_map(|key| keys.iter().position(|prompted| prompted == key))
            .collect(),
        None => (0..keys.len()).collect(),
    };
    if let Some(at) = pending_answers(items, done).and_then(|mut candidates| {
        candidates
            .find(|&at| !done[at] && matches!(items[at].action, GameAction::OrderTriggers { .. }))
    }) {
        done[at] = true;
    }
    Some(GameAction::OrderTriggers { order })
}

/// CR 603.3b: the prompt indices of `keys` in the order of the first recorded order naming every
/// one of them; `None` when no recorded order does.
fn covering_order(keys: &[OrderKey], related: &[Vec<OrderKey>]) -> Option<Vec<usize>> {
    let recorded = related
        .iter()
        .find(|order| keys.iter().all(|key| order.contains(key)))?;
    Some(
        recorded
            .iter()
            .filter_map(|key| keys.iter().position(|prompted| prompted == key))
            .collect(),
    )
}

/// How an ordered replay answers the decision prompts it meets before it stops at one.
enum Answering<'a> {
    /// These answers in turn; the replay stops at the first prompt past them.
    Path(std::collections::VecDeque<(PromptKey, PointAnswer)>),
    /// The road's answer at each prompt of the first run of prompts, or the prompt's first
    /// answer where the road has none; the replay stops at the first prompt after priority.
    Road(&'a Road),
}

/// Where an ordered replay stops: the prompts it answered, and, once it stops at a decision
/// prompt, the priority frame before that prompt, `None` when the prompt follows an answer with
/// no priority between.
struct PointStop<'a> {
    answering: Answering<'a>,
    taken: KeyedPath,
    reached: Option<Option<GameState>>,
}

impl PointStop<'_> {
    /// The answer at the decision prompt at `replay`, or `None` where the replay stops.
    fn answer(
        &mut self,
        replay: &GameState,
        after_priority: bool,
    ) -> Result<Option<(PromptKey, PointAnswer)>, OfferRefusal> {
        match &mut self.answering {
            Answering::Path(answers) => Ok(answers.pop_front()),
            Answering::Road(_) if after_priority && !self.taken.is_empty() => Ok(None),
            Answering::Road(road) => {
                let (key, answers) =
                    decision_prompt(replay, ORDER_EDGES).ok_or(OfferRefusal::UnanswerablePrompt)?;
                let answer = road
                    .iter()
                    .find(|(taken, _)| *taken == key)
                    .map(|(_, answer)| answer.clone())
                    .or_else(|| answers.into_iter().next())
                    .ok_or(OfferRefusal::UnanswerablePrompt)?;
                Ok(Some((key, answer)))
            }
        }
    }
}

/// One answer at a decision prompt: an order of its triggers, one of its options, or the
/// replacement effect applied next (CR 616.1f re-prompts for the rest).
#[derive(Debug, Clone, PartialEq)]
enum PointAnswer {
    Order(Vec<Label>),
    Option(GameAction),
    Replacement(Label),
}

/// What makes two decision prompts the same point: an ordering point's occurrences, or the
/// choice, the triggered ability asking it, and how many options it offers.
#[derive(Debug, Clone, PartialEq, Eq)]
enum PromptKey {
    Order {
        point: ChoicePoint,
        labels: Vec<Label>,
    },
    Choice {
        point: ChoicePoint,
        asker: Occurrence,
        // CR 104.4b: a covered decision point offers exactly the start's options.
        options: usize,
    },
}

/// One answer at each decision prompt of a run of prompts with no priority between.
type KeyedPath = Vec<(PromptKey, PointAnswer)>;

/// CR 601.2c + CR 608.2d: each option of the target or card choice at `replay`, as its answer.
///
/// CR 608.2d + CR 107.1c: a card choice's answers are the legal SELECTIONS its cardinality
/// admits (one card for an exact-one pick; every subset, the empty one included, for "any
/// number"). `None` when the domain holds more than `limit` selections, so the proof declines
/// rather than enumerating past its bound.
fn choice_options(replay: &GameState, limit: usize) -> Option<Vec<GameAction>> {
    match &replay.waiting_for {
        WaitingFor::TriggerTargetSelection { selection, .. } => Some(
            selection
                .current_legal_targets
                .iter()
                .map(|target| GameAction::ChooseTarget {
                    target: Some(target.clone()),
                })
                .collect(),
        ),
        WaitingFor::RevealChoice {
            cards, cardinality, ..
        } => {
            // Exact-one is the historical shape: one selection per card, no subset walk.
            if *cardinality == ObjectSelectionCardinality::SINGLE {
                return (cards.len() <= limit).then(|| {
                    cards
                        .iter()
                        .map(|&card| GameAction::SelectCards { cards: vec![card] })
                        .collect()
                });
            }
            // Any other cardinality walks the subsets: 2^n of them, so past `MAX_SUBSET_WALK`
            // eligible cards the proof declines instead of enumerating.
            if cards.len() > MAX_SUBSET_WALK {
                return None;
            }
            let mut selections = Vec::new();
            for mask in 0u32..(1u32 << cards.len()) {
                let chosen: Vec<_> = cards
                    .iter()
                    .enumerate()
                    .filter(|&(bit, _)| mask & (1 << bit) != 0)
                    .map(|(_, &card)| card)
                    .collect();
                if !cardinality.admits(chosen.len()) {
                    continue;
                }
                // CR 608.2d: each order is a separate answer. Decline the
                // proof before allocating permutations beyond its budget.
                if replay.waiting_for.reveal_choice_is_ordered() {
                    if order_count(chosen.len()) > limit - selections.len() {
                        return None;
                    }
                    selections.extend(
                        class_orders(&chosen)
                            .into_iter()
                            .map(|cards| GameAction::SelectCards { cards }),
                    );
                    continue;
                }
                if selections.len() == limit {
                    return None;
                }
                selections.push(GameAction::SelectCards { cards: chosen });
            }
            Some(selections)
        }
        WaitingFor::NamedChoice { options, .. } => (options.len() <= limit).then(|| {
            options
                .iter()
                .map(|choice| GameAction::ChooseOption {
                    choice: choice.clone(),
                })
                .collect()
        }),
        WaitingFor::EffectZoneChoice { cards, count, .. } => {
            if cards.len() > MAX_SUBSET_WALK {
                return None;
            }
            let mut selections = Vec::new();
            for mask in 0u32..(1u32 << cards.len()) {
                if mask.count_ones() as usize != *count {
                    continue;
                }
                if selections.len() == limit {
                    return None;
                }
                let chosen = cards
                    .iter()
                    .enumerate()
                    .filter(|&(bit, _)| mask & (1 << bit) != 0)
                    .map(|(_, &card)| card)
                    .collect();
                selections.push(GameAction::SelectCards { cards: chosen });
            }
            Some(selections)
        }
        _ => Some(Vec::new()),
    }
}

/// CR 400.7: the triggered ability asking the choice at `replay`, by its source and text: the one
/// being put on the stack for a target, the one resolving for a card; or the resolving spell.
fn choice_asker(replay: &GameState) -> Option<Occurrence> {
    match &replay.waiting_for {
        WaitingFor::TriggerTargetSelection {
            source_id,
            description,
            ..
        } => {
            let source = replay.objects.get(&(*source_id)?)?;
            Some(Occurrence::of(&source.name, description.as_ref()))
        }
        _ => {
            let entry = replay.resolving_stack_entry.as_ref()?;
            match &entry.kind {
                StackEntryKind::TriggeredAbility {
                    source_name,
                    description,
                    ..
                } => Some(Occurrence::of(source_name, description.as_ref())),
                // CR 707.10: a resolving spell, a copy included, asks by its object's name.
                StackEntryKind::Spell { .. } => {
                    Some(Occurrence::of(&replay.objects.get(&entry.id)?.name, None))
                }
                _ => None,
            }
        }
    }
}

/// CR 603.3b + CR 608.2d: the points the every-option proof enumerates: the live classifier's, and
/// while outcomes are admitted, every named choice among several options and every exact card
/// choice, since an undrawn outcome can open one with no live answer to replay.
fn proof_point(replay: &GameState) -> Option<ChoicePoint> {
    replay.waiting_for.option_point().or_else(|| {
        if !outcomes_admitted() {
            return None;
        }
        match &replay.waiting_for {
            WaitingFor::NamedChoice {
                options,
                free_entry: None,
                ..
            } if options.len() >= 2 => Some(ChoicePoint::ResolutionSet),
            WaitingFor::EffectZoneChoice {
                cards,
                count,
                up_to: false,
                is_cost_payment: false,
                mass_library_order: None,
                ..
            } if 0 < *count && *count < cards.len() => Some(ChoicePoint::ResolutionSet),
            _ => None,
        }
    })
}

/// CR 608.2d: the only answer a forced one-option choice has, from the live classifier, and
/// while outcomes are admitted, at a named or card choice [`proof_point`] admits or a keep among
/// identical results.
fn proof_forced_answer(replay: &GameState) -> Option<GameAction> {
    replay.waiting_for.forced_one_option_answer().or_else(|| {
        if !outcomes_admitted() {
            return None;
        }
        match &replay.waiting_for {
            WaitingFor::NamedChoice {
                options,
                free_entry: None,
                ..
            } if options.len() == 1 => Some(GameAction::ChooseOption {
                choice: options[0].clone(),
            }),
            WaitingFor::EffectZoneChoice {
                cards,
                count,
                up_to: false,
                is_cost_payment: false,
                mass_library_order: None,
                ..
            } if 0 < *count && *count == cards.len() => Some(GameAction::SelectCards {
                cards: cards.clone(),
            }),
            // CR 706.6: the rolls offered are those tied for the lowest, so ignoring any of them
            // leaves the same results.
            WaitingFor::DieKeepChoice {
                ignorable_indices,
                ignore_count,
                ..
            } => Some(GameAction::SelectDieRolls {
                ignore_indices: ignorable_indices[..*ignore_count].to_vec(),
            }),
            // CR 614.1a + CR 705.1: when every coin of a set shows one result, keeping any
            // keeps it.
            WaitingFor::CoinFlipKeepChoice { sets, .. }
                if sets
                    .iter()
                    .all(|coins| coins.iter().all(|coin| *coin == coins[0])) =>
            {
                Some(GameAction::SelectCoinFlips {
                    keep_indices: vec![0; sets.len()],
                })
            }
            _ => None,
        }
    })
}

/// The decision prompt at `replay`: its key and every answer; `None` past `limit` answers or
/// where the prompt cannot be keyed.
fn decision_prompt(replay: &GameState, limit: usize) -> Option<(PromptKey, Vec<PointAnswer>)> {
    let point = proof_point(replay)?;
    match point {
        ChoicePoint::TriggerOrder => {
            let labels = point_labels(replay)?;
            if order_count(labels.len()) > limit {
                return None;
            }
            let answers = class_orders(&labels)
                .into_iter()
                .map(PointAnswer::Order)
                .collect();
            let key = PromptKey::Order {
                point,
                labels: point_key(&labels),
            };
            Some((key, answers))
        }
        ChoicePoint::AnnouncedTarget | ChoicePoint::ResolutionSet => {
            let options = choice_options(replay, limit)?;
            if options.len() > limit {
                return None;
            }
            let key = PromptKey::Choice {
                point,
                asker: choice_asker(replay)?,
                options: options.len(),
            };
            Some((key, options.into_iter().map(PointAnswer::Option).collect()))
        }
        ChoicePoint::ReplacementOrder => {
            let labels = replacement_labels(replay)?;
            if labels.len() > limit {
                return None;
            }
            let answers = labels
                .iter()
                .cloned()
                .map(PointAnswer::Replacement)
                .collect();
            let key = PromptKey::Order {
                point,
                labels: point_key(&labels),
            };
            Some((key, answers))
        }
        ChoicePoint::MayGate
        | ChoicePoint::TapCost
        | ChoicePoint::ProliferateSet
        | ChoicePoint::ManaColor
        | ChoicePoint::ConvokeTaps
        | ChoicePoint::Mode
        | ChoicePoint::UnlessBreak
        | ChoicePoint::AttackTarget
        | ChoicePoint::CleanupDiscard => None,
    }
}

/// CR 616.1 + CR 400.7: the effects the replacement prompt at `replay` asks to choose among, by
/// source and description, in prompt order.
fn replacement_labels(replay: &GameState) -> Option<Vec<Label>> {
    let WaitingFor::ReplacementChoice { candidates, .. } = &replay.waiting_for else {
        return None;
    };
    Some(ranked(
        candidates
            .iter()
            .map(|candidate| Occurrence::of(&candidate.source_name, Some(&candidate.description)))
            .collect(),
    ))
}

/// The action that gives `answer` at the prompt at `replay`; an option or a replacement effect is
/// answered only by the same option or effect among the prompt's, never by its position.
fn answer_action(replay: &GameState, answer: &PointAnswer) -> Option<GameAction> {
    match answer {
        PointAnswer::Order(order) => Some(GameAction::OrderTriggers {
            order: order_indices(&point_labels(replay)?, order)?,
        }),
        PointAnswer::Option(chosen) => choice_options(replay, ORDER_EDGES)?
            .contains(chosen)
            .then(|| chosen.clone()),
        PointAnswer::Replacement(label) => Some(GameAction::ChooseReplacement {
            index: replacement_labels(replay)?
                .iter()
                .position(|candidate| candidate == label)?,
        }),
    }
}

/// CR 603.3b + CR 601.2c + CR 608.2d: every answer sequence from the decision prompt at `prompt`
/// through the decision prompts that follow it with no priority between, each later prompt read
/// in its own branch; `None` past `limit` sequences or at a prompt that cannot be answered.
fn decision_paths(prompt: &GameState, limit: usize) -> Option<(PromptKey, Vec<KeyedPath>)> {
    let (key, answers) = decision_prompt(prompt, limit)?;
    let seat = prompt.waiting_for.acting_player()?;
    let mut paths: Vec<KeyedPath> = Vec::new();
    for answer in answers {
        let mut next = prompt.clone();
        let action = answer_action(&next, &answer)?;
        apply_for_seat_with_mode(&mut next, seat, action, PublicFinalizeMode::RulesOnly).ok()?;
        let tails = if proof_point(&next).is_some() {
            decision_paths(&next, limit)?.1
        } else {
            vec![Vec::new()]
        };
        for mut tail in tails {
            tail.insert(0, (key.clone(), answer.clone()));
            paths.push(tail);
            if paths.len() > limit {
                return None;
            }
        }
    }
    Some((key, paths))
}

/// [`replay_cycle`]; with `stop`, priority never ends the cycle and the replay stops at a
/// decision point, answering any other prompt no recorded answer takes with its forced answer.
#[allow(clippy::too_many_arguments)]
fn replay_cycle_ordered(
    replay: &mut GameState,
    items: &[PeriodItem],
    end: &FrameEnd,
    choices: &mut Vec<PinnedDecision>,
    frames: Option<&mut Vec<GameState>>,
    events: &mut Vec<GameEvent>,
    stop: Option<&mut PointStop<'_>>,
    declared: Declared<'_>,
) -> Result<Vec<String>, OfferRefusal> {
    let mut judge = Judge::of(replay, end);
    let started = seats(replay);
    let mut done = vec![false; items.len()];
    let payments = RepetitionPayments::enter(replay, end, items);
    let out = replay_cycle_judged(
        replay, items, end, choices, frames, events, stop, declared, &mut judge, &mut done,
    );
    match &out {
        Ok(_) => payments.came_round(replay, end),
        Err(_) => drop(payments),
    }
    end.stop.set(
        out.is_err()
            .then(|| done.iter().position(|made| !made).unwrap_or(items.len())),
    );
    match (out, judge) {
        (Err(refusal), Some(judge)) if refusal != OfferRefusal::RepetitionDiverged => {
            // CR 733.2c: a repetition that ends the game or a seat's stay is performed, so it is
            // judged where it ended.
            let ended = stopped(replay, end.holder, &started, refusal.clone());
            if ended.performed() {
                judge.finish(replay, end, Some(std::mem::discriminant(&ended)))?;
            }
            Err(refusal)
        }
        (out, _) => out,
    }
}

/// [`replay_cycle_ordered`] walked by `judge`, which it finishes where the repetition comes round.
#[allow(clippy::too_many_arguments)]
fn replay_cycle_judged(
    replay: &mut GameState,
    items: &[PeriodItem],
    end: &FrameEnd,
    choices: &mut Vec<PinnedDecision>,
    mut frames: Option<&mut Vec<GameState>>,
    events: &mut Vec<GameEvent>,
    mut stop: Option<&mut PointStop<'_>>,
    declared: Declared<'_>,
    judge: &mut Option<Judge>,
    done: &mut [bool],
) -> Result<Vec<String>, OfferRefusal> {
    let _resolutions = CycleResolutions::enter();
    let own_top = end.own_top(replay);
    let lapse = end.answers == UnaskedAnswers::Lapse;
    let mut performed = Vec::new();
    let mut last_priority: Option<GameState> = None;
    let mut hidden_ask = (!lapse
        && (items.iter().any(|item| item.hidden_read.is_some()) || !end.standing.is_empty()))
    .then_some(HiddenAsk { bound: None });
    let start = play_trace::WindowKey::of(replay);
    // The stack entries no target credit may come from: those standing at the last priority
    // beat, and each entry whose targets a prompt asked for.
    let mut seen: Vec<ObjectId> = replay.stack.iter().map(|entry| entry.id).collect();
    let take = crate::game::engine_casting::in_confirmed_take() && end.selects_below.is_none();
    let mut stacked: BTreeSet<ObjectId> = replay.stack.iter().map(|entry| entry.id).collect();
    let mut pushed = 0;
    let (mut depth, mut changed) = (stacked.len(), 0);
    let mut search_watch = SearchWatch::default();
    for beat in 0.. {
        crate::game::period_batch::spend_step(replay);
        search_watch.observe(replay, end.holder, items, done)?;
        if let Some(reveal) = end.reveal.borrow_mut().as_mut() {
            match reveal {
                Reveal::Watch { hidden, last } => {
                    // CR 701.23a: the holder chose the picks in their dialogue.
                    let hidden = hidden.get_or_insert_with(|| {
                        let mut hidden = crate::game::visibility::hidden_from(replay, end.holder);
                        hidden.retain(|id| !end.picks.contains(id));
                        hidden
                    });
                    // CR 401.2: shown to the holder. CR 800.4a: a card whose owner left the game
                    // leaves it with them, which shows the holder nothing.
                    let shown: BTreeSet<ObjectId> =
                        crate::game::visibility::shown(replay, end.holder, hidden)
                            .into_iter()
                            .filter(|id| {
                                replay.objects.get(id).is_some_and(|object| {
                                    !replay.eliminated_players.contains(&object.owner)
                                })
                            })
                            .collect();
                    if !shown.is_empty() {
                        hidden.retain(|id| !shown.contains(id));
                        *last = Some(beat);
                    }
                }
                // CR 733.2a: the shortcut ends at the holder's first priority after the last
                // card it could not predict is shown.
                Reveal::StopAfter(from) => {
                    if beat >= *from
                        && matches!(replay.waiting_for, WaitingFor::Priority { player } if player == end.holder)
                    {
                        return Err(OfferRefusal::RepetitionDiverged);
                    }
                }
            }
        }
        if let Some(ask) = hidden_ask.as_mut() {
            ask.observe(replay, items, done, &end.standing)?;
        }
        if let Some(judge) = judge.as_mut() {
            judge.walk(replay, end)?;
        }
        if take {
            // Entries are pushed on top, so the new ones are those above the newest one seen.
            let new = (replay.stack.iter().rev())
                .take_while(|entry| stacked.insert(entry.id))
                .count();
            pushed += new;
            if new > 0 || replay.stack.len() != depth {
                (depth, changed) = (replay.stack.len(), beat);
            }
        }
        // CR 117.4 + CR 733.2c: a take's repetition (the take guard holds) has the beats for each
        // entry that resolves or is put on the stack, up to `MAX_OBJECT_GROWTH` new ones, so
        // neither the passes nor the prompts of draining them end it partway.
        if beat - changed >= CYCLE_BEATS || pushed > MAX_OBJECT_GROWTH {
            break;
        }
        if replay.game_end.is_some() || !end.admits(start, replay) {
            return Err(OfferRefusal::NoRecurrence);
        }
        // A trigger's targets are set once it is on the stack, so they are read at priority.
        match replay.waiting_for {
            WaitingFor::Priority { .. } => {
                if let Some(candidates) = pending_answers(items, done) {
                    announced_declared(replay, end, &seen, items, done, candidates, declared)?;
                }
                seen = replay.stack.iter().map(|entry| entry.id).collect();
            }
            // CR 603.3d: the prompted trigger is already on the stack, under construction.
            WaitingFor::TriggerTargetSelection { .. } => seen.extend(replay.pending_trigger_entry),
            _ => {}
        }
        let pending = pending_answers(items, done);
        let next = pending.as_ref().map(|candidates| candidates.start);
        if let WaitingFor::Priority { player } = replay.waiting_for {
            if let Some(frames) = frames.as_deref_mut() {
                frames.push(replay.clone());
            }
            if stop.is_some() {
                last_priority = Some(replay.clone());
            } else if beat > 0 && end.reached(start, replay, own_top.as_ref()) {
                OUTCOMES.with(|record| {
                    if let Some(record) = record.borrow_mut().as_mut() {
                        end.came_round(replay, record);
                    }
                });
                // CR 733.2a: a lapsing run comes round once its plays are made.
                if cycle_complete(items, done)
                    || ((lapse || end.departed(replay)) && only_answers_unmade(items, done))
                {
                    if let Some(judge) = judge.take() {
                        judge.finish(replay, end, None)?;
                    }
                    return Ok(performed);
                }
            }
            // An answer whose prompt never comes within the step stays pending for a later prompt.
            // CR 117.4: passing on an empty stack ends the step, so only a period inside one step
            // goes past it.
            let next = match &pending {
                // CR 733.2a: a lapsing run's answers whose prompt has not come by the holder's
                // priority at the frame's depth lapse, and the next play is due.
                Some(range)
                    if lapse
                        && end.reach == PeriodReach::InStep
                        && end.depth_at(replay) <= end.depth
                        && range.end < items.len() =>
                {
                    done[range.clone()].fill(true);
                    Some(range.end)
                }
                Some(range)
                    if end.reach == PeriodReach::InStep
                        && replay.stack.is_empty()
                        && range.end < items.len()
                        && range
                            .clone()
                            .all(|at| done[at] || items[at].mandatory_answer) =>
                {
                    Some(range.end)
                }
                _ => next,
            };
            let Some(at) = next else {
                Judge::pass(judge.as_mut(), replay, player, &mut performed, events, end)?;
                continue;
            };
            let item = &items[at];
            if item.due(replay, end) {
                let action = rebound(item, replay);
                step(
                    replay,
                    player,
                    action,
                    OfferRefusal::IllegalReplayedPlay,
                    events,
                )?;
                done[at] = true;
            } else {
                Judge::pass(judge.as_mut(), replay, player, &mut performed, events, end)?;
            }
            continue;
        }
        if let (Some(stop), Some(_)) = (stop.as_deref_mut(), proof_point(replay)) {
            let player = replay
                .waiting_for
                .acting_player()
                .ok_or(OfferRefusal::UnanswerablePrompt)?;
            let Some((key, answer)) = stop.answer(replay, last_priority.is_some())? else {
                stop.reached = Some(last_priority.take());
                return Ok(performed);
            };
            let action = answer_action(replay, &answer).ok_or(OfferRefusal::UnanswerablePrompt)?;
            step(
                replay,
                player,
                action,
                OfferRefusal::UnanswerablePrompt,
                events,
            )?;
            stop.taken.push((key, answer));
            last_priority = None;
            continue;
        }
        let answered = match pending {
            None => false,
            Some(candidates) => {
                let at = candidates.start;
                if answer_declared(
                    replay,
                    end,
                    items,
                    done,
                    candidates.clone(),
                    declared,
                    events,
                )? {
                    continue;
                }
                let item = &items[at];
                if item.play == Some((end.depth_at(replay), PromptClass::Other)) {
                    let action = rebound(item, replay);
                    step(
                        replay,
                        item.seat,
                        action,
                        OfferRefusal::IllegalReplayedPlay,
                        events,
                    )?;
                    done[at] = true;
                    continue;
                }
                answer(replay, end, items, done, candidates, choices, events)?
            }
        };
        if !answered {
            // CR 616.1 + CR 733.2a: an order among replacement effects the record never made is
            // the declaration's.
            if let Some((action, seat)) =
                declared_replacement(replay, declared).zip(replay.waiting_for.acting_player())
            {
                if let Some((_, iteration)) = declared {
                    end.note_answer(iteration, |record| {
                        declared_replacement(replay, Some((record, iteration))).as_ref()
                            == Some(&action)
                    });
                }
                step(
                    replay,
                    seat,
                    action,
                    OfferRefusal::UnanswerablePrompt,
                    events,
                )?;
                continue;
            }
            // CR 514.1 + CR 733.2a: a cleanup discard the record does not answer.
            if let Some(action) =
                declared_cleanup_discard(replay, end, items, done, choices, declared)?
            {
                step(
                    replay,
                    end.holder,
                    action,
                    OfferRefusal::UnanswerablePrompt,
                    events,
                )?;
                continue;
            }
            // CR 603.3b + CR 733.2a: an order the record made answers the triggers it names.
            if let Some((order, seat)) =
                related_order(replay, end, items, done).zip(replay.waiting_for.acting_player())
            {
                step(
                    replay,
                    seat,
                    order,
                    OfferRefusal::UnanswerablePrompt,
                    events,
                )?;
                continue;
            }
            // CR 603.3d + CR 733.2a: a trigger's target past the record.
            if let Some((action, seat)) = unrecorded_target(replay, end, items, choices, declared) {
                step(
                    replay,
                    seat,
                    action,
                    OfferRefusal::UnanswerablePrompt,
                    events,
                )?;
                continue;
            }
            // CR 707.10 + CR 707.10c + CR 733.2a: a copy the record does not answer keeps the
            // targets it was made with; the every-option proof never assumes it (CR 104.4b).
            if let WaitingFor::CopyRetarget {
                player,
                can_keep_rest: true,
                ..
            } = replay.waiting_for
            {
                if stop.is_none() && player == end.holder {
                    step(
                        replay,
                        player,
                        GameAction::KeepAllCopyTargets,
                        OfferRefusal::UnanswerablePrompt,
                        events,
                    )?;
                    continue;
                }
            }
            // CR 608.2d: an order the period did not record meets a choice with one option.
            let forced = stop
                .is_some()
                .then(|| proof_forced_answer(replay))
                .flatten()
                .zip(replay.waiting_for.acting_player());
            let Some((action, seat)) = forced else {
                if hidden_ask
                    .as_ref()
                    .is_some_and(|ask| ask.refuses_at_prompt(replay, done))
                {
                    // CR 733.2a + CR 401.2: the answer acted on a card its asking resolution drew
                    // from a zone hidden from its holder.
                    return Err(OfferRefusal::UnpredictableOutcome {
                        source: OutcomeSource::HiddenCard,
                    });
                }
                return Err(OfferRefusal::UnanswerablePrompt);
            };
            step(
                replay,
                seat,
                action,
                OfferRefusal::UnanswerablePrompt,
                events,
            )?;
        }
    }
    Err(OfferRefusal::NoRecurrence)
}

/// A recorded answer made at a cleanup discard prompt: a selection of cards that is neither a
/// cost's nor a choice at a decision point.
fn recorded_discard(item: &PeriodItem) -> bool {
    matches!(item.action, GameAction::SelectCards { .. })
        && item.play.is_none()
        && item.cost_move.is_none()
        && item.point.is_none()
}

/// CR 514.1: the period's cleanup point, keyed by the card its first play plays, as a convoke is
/// keyed by the card cast.
fn cleanup_discard_pin(state: &GameState, items: &[PeriodItem]) -> Option<PinnedDecision> {
    let play = items.iter().find(|item| item.play.is_some())?;
    let card_id = match rebound(play, state) {
        GameAction::CastSpell { card_id, .. } => card_id,
        action => {
            let id = action.related_object_ids().into_iter().next()?;
            state.objects.get(&id)?.card_id
        }
    };
    Some(PinnedDecision::CleanupDiscard {
        slot: DecisionSlot::first(
            YieldTarget::AllCopies {
                card_id,
                trigger_description: None,
            },
            ChoicePoint::CleanupDiscard,
        ),
    })
}

/// CR 514.1 + CR 733.2a: the holder's cleanup discard made with cards in hand that no period item
/// names: the newest when any card answers, or, when only shown cards answer, the first in hand
/// whose identity the holder sees on `replay` (CR 402.3 + CR 401.2). `None` when too few remain.
fn cleanup_discard_selection(
    replay: &GameState,
    items: &[PeriodItem],
    holder: PlayerId,
) -> Option<GameAction> {
    let WaitingFor::DiscardToHandSize {
        player,
        count,
        cards,
    } = &replay.waiting_for
    else {
        return None;
    };
    if *player != holder {
        return None;
    }
    let named: BTreeSet<ObjectId> = items
        .iter()
        .flat_map(|item| rebound(item, replay).related_object_ids())
        .collect();
    if crate::analysis::resource::cleanup_discard_bound(replay)
        == (CleanupBound::Answered {
            cards: AnswerCards::Shown,
        })
    {
        let chosen: Vec<ObjectId> = cards
            .iter()
            .filter(|id| {
                !named.contains(id)
                    && crate::game::visibility::interaction_object_identity_is_visible(replay, **id)
            })
            .take(*count)
            .copied()
            .collect();
        return (chosen.len() == *count).then_some(GameAction::SelectCards { cards: chosen });
    }
    let mut chosen: Vec<ObjectId> = (cards.iter().rev())
        .filter(|id| !named.contains(id))
        .take(*count)
        .copied()
        .collect();
    if chosen.len() != *count {
        return None;
    }
    chosen.reverse();
    Some(GameAction::SelectCards { cards: chosen })
}

/// CR 514.1 + CR 733.2a: the selection answering the holder's cleanup discard where the record
/// does not, when the declaration pins the period's cleanup point, or in a confirmer's run of a
/// period whose discard is answered, which records the pin. A recorded discard it stands for is
/// made.
fn declared_cleanup_discard(
    replay: &GameState,
    end: &FrameEnd,
    items: &[PeriodItem],
    done: &mut [bool],
    choices: &mut Vec<PinnedDecision>,
    declared: Declared<'_>,
) -> Result<Option<GameAction>, OfferRefusal> {
    if !matches!(replay.waiting_for, WaitingFor::DiscardToHandSize { player, .. } if player == end.holder)
    {
        return Ok(None);
    }
    let Some(pin) = cleanup_discard_pin(replay, items) else {
        return Ok(None);
    };
    let answered = match declared {
        Some((template, iteration)) => crate::analysis::decision_template::take_answer(
            template,
            iteration,
            replay,
            ChoicePoint::CleanupDiscard,
            |source| *source == pin.slot().source,
        )
        .is_some(),
        None => matches!(end.cleanup, CleanupBound::Answered { .. }),
    };
    if !answered {
        return Ok(None);
    }
    let Some(action) = cleanup_discard_selection(replay, items, end.holder) else {
        return Ok(None);
    };
    if declared.is_none() {
        record_choice(choices, Some(pin))?;
    }
    if let Some(at) = pending_answers(items, done)
        .and_then(|mut candidates| candidates.find(|&at| !done[at] && recorded_discard(&items[at])))
    {
        done[at] = true;
    }
    Ok(Some(action))
}

/// CR 603.3d + CR 601.2c + CR 733.2a: the answer to a one-target prompt of a trigger the record
/// does not answer here: the declaration's pin for its source, else the record's answer to that
/// source in this repetition, else the run's; failing those, only in a confirmer's run with no
/// declaration and only for a source no recorded answer names, the lowest-id legal object present
/// at the run's start, kept as the run's answer. A pin that no longer resolves to a legal target
/// refuses and is never replaced (CR 400.7).
fn unrecorded_target(
    replay: &GameState,
    end: &FrameEnd,
    items: &[PeriodItem],
    choices: &[PinnedDecision],
    declared: Declared<'_>,
) -> Option<(GameAction, PlayerId)> {
    use crate::analysis::decision_template::{resolve_target_ref, take_answer};
    let WaitingFor::TriggerTargetSelection {
        player,
        source_id: Some(source_id),
        target_slots,
        ..
    } = &replay.waiting_for
    else {
        return None;
    };
    let (player, source_id) = (*player, *source_id);
    // CR 115.3: one object may fill several slots, so a per-slot rule would be a choice of its own.
    let [slot] = target_slots.as_slice() else {
        return None;
    };
    let prompted = |source: &crate::analysis::decision_template::DecisionSource| {
        crate::game::engine::slot_source_prompted(replay, source, source_id)
    };
    // CR 733.2a: the proposal covers "the predictable results of the sequence of choices", so an
    // occurrence the repetition's own events add takes its source's one pin.
    if let Some((template, iteration)) = declared {
        if let Some(decision) = take_answer(
            template,
            iteration,
            replay,
            ChoicePoint::AnnouncedTarget,
            prompted,
        ) {
            let targets = pinned_targets(decision).ok()?;
            end.note_answer(iteration, |record| {
                take_answer(
                    record,
                    iteration,
                    replay,
                    ChoicePoint::AnnouncedTarget,
                    prompted,
                )
                .is_some_and(|answer| pinned_targets(answer).is_ok_and(|aim| aim == targets))
            });
            return Some((GameAction::SelectTargets { targets }, player));
        }
    }
    let held = |pins: &[PinnedDecision]| {
        pins.iter()
            .find(|pin| {
                matches!(pin, PinnedDecision::Targets { slot, .. }
                    if slot.point == ChoicePoint::AnnouncedTarget && prompted(&slot.source))
            })
            .cloned()
    };
    let answered = held(choices).or_else(|| held(&end.announced.borrow()));
    if let Some(PinnedDecision::Targets {
        slot: pinned,
        targets,
    }) = answered
    {
        let targets = (targets.iter())
            .map(|pin| resolve_target_ref(pin, &pinned, 0, replay))
            .collect::<Option<Vec<_>>>()
            .filter(|targets| {
                targets
                    .iter()
                    .all(|target| slot.legal_targets.contains(target))
            })?;
        return Some((GameAction::SelectTargets { targets }, player));
    }
    // CR 733.2a: a source the player answered keeps the player's own choices.
    if items
        .iter()
        .any(|item| item.rebound_trigger_source(replay) == Some(source_id))
    {
        return None;
    }
    // CR 733.2a: the proposal is stated at the offer, where no object a repetition
    // creates exists, and the lowest id makes every selecting run choose alike.
    let below = end.selects_below.filter(|_| declared.is_none())?;
    #[expect(clippy::disallowed_methods, reason = "lowest legal object id")]
    let chosen = (slot.legal_targets.iter())
        .filter_map(|target| match target {
            TargetRef::Object(id) if id.0 < below => Some(*id),
            TargetRef::Object(_) | TargetRef::Player(_) => None,
        })
        .min()?;
    end.announced.borrow_mut().push(PinnedDecision::Targets {
        slot: DecisionSlot::first(
            object_decision_source(replay, source_id)?,
            ChoicePoint::AnnouncedTarget,
        ),
        targets: vec![TargetPin::ByIdentity(object_decision_source(
            replay, chosen,
        )?)],
    });
    Some((
        GameAction::SelectTargets {
            targets: vec![TargetRef::Object(chosen)],
        },
        player,
    ))
}

/// CR 616.1: the answer to the replacement-order prompt at `replay` that applies first the
/// candidate `declared` places first; `None` unless `declared` places every candidate the prompt
/// lists.
fn declared_replacement(replay: &GameState, declared: Declared<'_>) -> Option<GameAction> {
    let (template, _) = declared?;
    let WaitingFor::ReplacementChoice { candidates, .. } = &replay.waiting_for else {
        return None;
    };
    // CR 733.2a: an order pin describes no answer to a "may" or a destination choice.
    if replay.waiting_for.option_point() != Some(ChoicePoint::ReplacementOrder) {
        return None;
    }
    #[expect(clippy::disallowed_methods, reason = "earliest replacement slot")]
    let (index, _) = candidates
        .iter()
        .enumerate()
        .map(|(index, candidate)| {
            template.decisions.iter().find_map(|pin| {
                let (source, pos) = pin.replacement_place()?;
                crate::game::engine::slot_source_prompted(replay, source, candidate.source_id)
                    .then_some((index, pos))
            })
        })
        .collect::<Option<Vec<_>>>()?
        .into_iter()
        .min_by_key(|(_, pos)| *pos)?;
    Some(GameAction::ChooseReplacement { index })
}

/// CR 616.1 + CR 616.1e: one declaration per effect at the order prompt at `replay`, each placing
/// that effect first and the rest as the prompt lists them.
fn replacement_orders(replay: &GameState) -> Vec<Vec<PinnedDecision>> {
    let WaitingFor::ReplacementChoice { candidates, .. } = &replay.waiting_for else {
        return Vec::new();
    };
    if replay.waiting_for.option_point() != Some(ChoicePoint::ReplacementOrder) {
        return Vec::new();
    }
    let Some(sources) = candidates
        .iter()
        .map(|candidate| object_decision_source(replay, candidate.source_id))
        .collect::<Option<Vec<_>>>()
    else {
        return Vec::new();
    };
    (0..sources.len())
        .map(|first| {
            let mut order = sources.clone();
            order.rotate_left(first);
            order
                .into_iter()
                .zip(0u8..)
                .map(|(source, pos)| PinnedDecision::Order {
                    slot: DecisionSlot::first(source, ChoicePoint::ReplacementOrder),
                    pos,
                })
                .collect()
        })
        .collect()
}

/// CR 733.2a + CR 401.2: in a run that owes its unasked answers, the asking entry of a recorded
/// answer that acted on a card its resolution drew from a zone hidden from the answer's holder.
struct HiddenAsk {
    bound: Option<(ObjectId, Bound)>,
}

/// What a [`HiddenAsk`] binding waits on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Bound {
    /// The item's index: the binding ends when the replay makes it.
    Answer(usize),
    /// A stamped stored answer, which the replay's own store answers.
    Standing,
}

impl HiddenAsk {
    /// Unbinds a made answer, refuses once a bound entry is neither on the stack nor resolving
    /// (CR 608.2n), and binds at a priority beat the stack top whose source asked a stamped answer.
    fn observe(
        &mut self,
        replay: &GameState,
        items: &[PeriodItem],
        done: &[bool],
        standing: &[StandingRead],
    ) -> Result<(), OfferRefusal> {
        if let Some((entry, bound)) = self.bound {
            if matches!(bound, Bound::Answer(at) if done[at]) {
                self.bound = None;
            } else if !replay.stack.iter().any(|e| e.id == entry)
                && replay.resolving_stack_entry.as_ref().map(|e| e.id) != Some(entry)
            {
                // CR 733.2a + CR 401.2: the answer acted on a card its asking resolution drew
                // from a zone hidden from its holder.
                return Err(OfferRefusal::UnpredictableOutcome {
                    source: OutcomeSource::HiddenCard,
                });
            }
        }
        // CR 405.5: the top resolves when all pass.
        let (WaitingFor::Priority { .. }, Some(top)) = (&replay.waiting_for, replay.stack.back())
        else {
            return Ok(());
        };
        if standing
            .iter()
            .any(|read| read.rebound_source(replay) == top.source_id)
        {
            self.bound = Some((top.id, Bound::Standing));
        } else if let Some(at) = pending_answers(items, done).and_then(|mut range| {
            range.find(|&at| {
                !done[at] && items[at].rebound_hidden_read(replay) == Some(top.source_id)
            })
        }) {
            self.bound = Some((top.id, Bound::Answer(at)));
        }
        Ok(())
    }

    /// Whether the bound answer is the first unmade one at a prompt after its entry left the stack:
    /// the asking resolution's own prompt offers options without the card.
    fn refuses_at_prompt(&self, replay: &GameState, done: &[bool]) -> bool {
        self.bound.is_some_and(|(entry, bound)| {
            matches!(bound, Bound::Answer(at) if done.iter().position(|made| !made) == Some(at))
                && !replay.stack.iter().any(|e| e.id == entry)
        })
    }
}

/// The unmade items from the first one up to the next unmade play: the answers the current
/// prompt may take.
fn pending_answers(items: &[PeriodItem], done: &[bool]) -> Option<std::ops::Range<usize>> {
    let from = done.iter().position(|made| !made)?;
    let to = (from..items.len())
        .find(|&at| !done[at] && items[at].play.is_some())
        .unwrap_or(items.len());
    Some(from..to)
}

/// CR 800.4a: every unmade item is an answer the remaining seats may not ask.
fn only_answers_unmade(items: &[PeriodItem], done: &[bool]) -> bool {
    items
        .iter()
        .zip(done)
        .all(|(item, made)| *made || item.play.is_none())
}

/// Every item is made, except mandatory answers the replay went past without being asked them.
fn cycle_complete(items: &[PeriodItem], done: &[bool]) -> bool {
    let last_done = done.iter().rposition(|made| *made);
    items
        .iter()
        .zip(done)
        .enumerate()
        .all(|(at, (item, made))| {
            *made || (item.mandatory_answer && last_done.is_some_and(|last| at < last))
        })
}

/// CR 117.4: `player`'s side passes one seat, noting the triggered ability the pass resolves.
fn pass(
    replay: &mut GameState,
    player: PlayerId,
    performed: &mut Vec<String>,
    events: &mut Vec<GameEvent>,
) -> Result<(), OfferRefusal> {
    let top = replay.stack.back().and_then(|entry| {
        play_trace::resolution_identity(replay, entry).map(|identity| (entry.id, identity))
    });
    // CR 805.5b: a team passes only when every living member has, so once the
    // holder's pass is recorded the next beat is a teammate's — re-passing the
    // holder would leave the team holding priority for every remaining beat.
    let seat = super::topology::next_team_passer(replay, player);
    step(
        replay,
        seat,
        GameAction::PassPriority,
        OfferRefusal::UnanswerablePrompt,
        events,
    )?;
    if let Some((id, identity)) = top {
        if replay.stack.iter().all(|entry| entry.id != id) {
            performed.push(identity);
        }
    }
    Ok(())
}

/// CR 603.3d + CR 601.2c: answers a trigger's target prompt whose slot `declared` pins with the
/// declaration's targets at its repetition, in place of the recorded answer among `candidates`;
/// `false` when the declaration pins no slot of the prompt. CR 608.2b + CR 400.7: a pinned
/// target that is no longer there stops the repetition. A declare-attackers prompt is answered by
/// [`answer_declared_defenders`].
fn answer_declared(
    replay: &mut GameState,
    end: &FrameEnd,
    items: &[PeriodItem],
    done: &mut [bool],
    candidates: std::ops::Range<usize>,
    declared: Declared<'_>,
    events: &mut Vec<GameEvent>,
) -> Result<bool, OfferRefusal> {
    use crate::analysis::decision_template::take_answer;
    let Some((template, iteration)) = declared else {
        return Ok(false);
    };
    let (player, source_id) = match replay.waiting_for {
        WaitingFor::TriggerTargetSelection {
            player,
            source_id: Some(source_id),
            ..
        } => (player, source_id),
        WaitingFor::DeclareAttackers { .. } => {
            return answer_declared_defenders(
                replay,
                end,
                items,
                done,
                candidates,
                (template, iteration),
                events,
            )
        }
        _ => return Ok(false),
    };
    let Some(decision) = take_answer(
        template,
        iteration,
        replay,
        ChoicePoint::AnnouncedTarget,
        |source| crate::game::engine::slot_source_prompted(replay, source, source_id),
    ) else {
        return Ok(false);
    };
    let Some(recorded) = candidates.clone().find(|&at| {
        !done[at]
            && matches!(
                items[at].action,
                GameAction::SelectTargets { .. } | GameAction::ChooseTarget { .. }
            )
    }) else {
        return Ok(false);
    };
    let targets = pinned_targets(decision)?;
    end.note_answer(iteration, |record| {
        take_answer(
            record,
            iteration,
            replay,
            ChoicePoint::AnnouncedTarget,
            |source| crate::game::engine::slot_source_prompted(replay, source, source_id),
        )
        .is_some_and(|answer| pinned_targets(answer).is_ok_and(|aim| aim == targets))
    });
    step(
        replay,
        player,
        GameAction::SelectTargets { targets },
        OfferRefusal::IllegalReplayedPlay,
        events,
    )?;
    done[recorded] = true;
    Ok(true)
}

/// CR 508.1b: the attack target a declared defender pin names at this repetition among `legal`,
/// the targets its attacker may attack; `None` when the pin does not resolve or names an object
/// `legal` does not hold. A seat is judged by the reducer, which refuses one it cannot attack.
fn pinned_defender(
    decision: Result<
        crate::analysis::decision_template::ConcreteDecision,
        crate::analysis::decision_template::ReplayFailure,
    >,
    legal: &[crate::game::combat::AttackTarget],
) -> Option<crate::game::combat::AttackTarget> {
    use crate::game::combat::AttackTarget;
    match pinned_targets(decision).ok()?.as_slice() {
        [TargetRef::Player(seat)] => Some(AttackTarget::Player(*seat)),
        [TargetRef::Object(id)] => legal.iter().copied().find(|target| {
            matches!(target, AttackTarget::Planeswalker(at) | AttackTarget::Battle(at) if at == id)
        }),
        _ => None,
    }
}

/// CR 508.1b + CR 733.2c: answers the declare-attackers prompt with the recorded attack among
/// `candidates`, each attacker whose `AttackTarget` slot `declared` pins attacking the defender its
/// pin names at this repetition, and every other attacker as recorded (`reaimed_attack`); `false`
/// when the declaration pins no attacker of the recorded attack. A pinned defender that no longer
/// resolves, or that its attacker cannot attack, stops the repetition. The reducer judges the
/// declaration's legality (CR 508.1d + CR 508.1h).
fn answer_declared_defenders(
    replay: &mut GameState,
    end: &FrameEnd,
    items: &[PeriodItem],
    done: &mut [bool],
    candidates: std::ops::Range<usize>,
    (template, iteration): (&DecisionTemplate, u32),
    events: &mut Vec<GameEvent>,
) -> Result<bool, OfferRefusal> {
    use crate::analysis::decision_template::take_answer;
    let WaitingFor::DeclareAttackers {
        player,
        valid_attack_targets_by_attacker: Some(by_attacker),
        ..
    } = &replay.waiting_for
    else {
        return Ok(false);
    };
    let Some(recorded) = candidates
        .clone()
        .find(|&at| !done[at] && matches!(items[at].action, GameAction::DeclareAttackers { .. }))
    else {
        return Ok(false);
    };
    let action = rebound(&items[recorded], replay);
    let action = if end.departed(replay) {
        reaimed_attack(action, replay)
    } else {
        action
    };
    let GameAction::DeclareAttackers { attacks, bands } = action else {
        return Ok(false);
    };
    let mut pinned = false;
    let attacks = attacks
        .into_iter()
        .map(|(attacker, recorded_target)| {
            let Some(decision) = take_answer(
                template,
                iteration,
                replay,
                ChoicePoint::AttackTarget,
                |source| crate::game::engine::slot_source_prompted(replay, source, attacker),
            ) else {
                return Ok((attacker, recorded_target));
            };
            pinned = true;
            let legal = by_attacker.get(&attacker).map_or(&[][..], Vec::as_slice);
            let target = pinned_defender(decision, legal);
            end.note_answer(iteration, |record| {
                take_answer(
                    record,
                    iteration,
                    replay,
                    ChoicePoint::AttackTarget,
                    |source| crate::game::engine::slot_source_prompted(replay, source, attacker),
                )
                .map_or(Some(recorded_target), |answer| {
                    pinned_defender(answer, legal)
                }) == target
            });
            target
                .map(|target| (attacker, target))
                .ok_or(OfferRefusal::IllegalReplayedPlay)
        })
        .collect::<Result<Vec<_>, OfferRefusal>>()?;
    if !pinned {
        return Ok(false);
    }
    let player = *player;
    step(
        replay,
        player,
        GameAction::DeclareAttackers { attacks, bands },
        OfferRefusal::IllegalReplayedPlay,
        events,
    )?;
    done[recorded] = true;
    Ok(true)
}

/// CR 603.3d + CR 601.2c: each trigger put on the stack since the last priority beat with its
/// only legal target, asking no one, makes the next recorded mandatory target answer among
/// `candidates` when `declared` pins its slot and the target it got is the declaration's at this
/// repetition. CR 603.3b + CR 405.2: its controller may have stacked others of the batch above it,
/// so every entry outside `seen` is read in the order it was put on the stack.
fn announced_declared(
    replay: &GameState,
    end: &FrameEnd,
    seen: &[ObjectId],
    items: &[PeriodItem],
    done: &mut [bool],
    candidates: std::ops::Range<usize>,
    declared: Declared<'_>,
) -> Result<(), OfferRefusal> {
    use crate::analysis::decision_template::take_answer;
    let Some((template, iteration)) = declared else {
        return Ok(());
    };
    for entry in replay
        .stack
        .iter()
        .filter(|entry| !seen.contains(&entry.id))
    {
        let StackEntryKind::TriggeredAbility {
            source_id, ability, ..
        } = &entry.kind
        else {
            continue;
        };
        let Some(decision) = take_answer(
            template,
            iteration,
            replay,
            ChoicePoint::AnnouncedTarget,
            |source| crate::game::engine::slot_source_prompted(replay, source, *source_id),
        ) else {
            continue;
        };
        let Some(recorded) = candidates.clone().find(|&at| {
            !done[at]
                && items[at].mandatory_answer
                && matches!(
                    items[at].action,
                    GameAction::SelectTargets { .. } | GameAction::ChooseTarget { .. }
                )
        }) else {
            return Ok(());
        };
        // CR 603.3d + CR 601.2c: once any seat has left, a trigger's announced targets are not
        // compared with its pin, whichever seat the pin names.
        if !end.departed(replay)
            && crate::game::ability_utils::declared_targets_in_chain(ability)
                != pinned_targets(decision)?
        {
            return Err(OfferRefusal::IllegalReplayedPlay);
        }
        done[recorded] = true;
    }
    Ok(())
}

/// The targets a declared target pin names at this repetition; a pin that does not resolve here
/// refuses the replayed play.
fn pinned_targets(
    decision: Result<
        crate::analysis::decision_template::ConcreteDecision,
        crate::analysis::decision_template::ReplayFailure,
    >,
) -> Result<Vec<TargetRef>, OfferRefusal> {
    use crate::analysis::decision_template::{ConcreteDecision, ConcreteTarget};
    let ConcreteDecision::Targets { targets, .. } =
        decision.map_err(|_| OfferRefusal::IllegalReplayedPlay)?
    else {
        return Err(OfferRefusal::UnanswerablePrompt);
    };
    Ok(targets
        .into_iter()
        .map(|target| match target {
            ConcreteTarget::Object(id) => TargetRef::Object(id),
            ConcreteTarget::Player(seat) => TargetRef::Player(seat),
        })
        .collect())
}

/// CR 508.1b + CR 800.4a: `action` with each attack the record aimed at a player who has left
/// declared at the one attack target its attacker has left; with more left, which one it attacks
/// is a choice the record does not hold, so the attack stays as recorded.
fn reaimed_attack(action: GameAction, replay: &GameState) -> GameAction {
    let (
        GameAction::DeclareAttackers { attacks, bands },
        WaitingFor::DeclareAttackers {
            valid_attack_targets_by_attacker: Some(by_attacker),
            ..
        },
    ) = (&action, &replay.waiting_for)
    else {
        return action;
    };
    let attacks = attacks
        .iter()
        .map(
            |&(attacker, target)| match (target, by_attacker.get(&attacker).map(Vec::as_slice)) {
                (crate::game::combat::AttackTarget::Player(seat), Some(&[only]))
                    if !crate::game::players::is_alive(replay, seat) =>
                {
                    (attacker, only)
                }
                _ => (attacker, target),
            },
        )
        .collect();
    GameAction::DeclareAttackers {
        attacks,
        bands: bands.clone(),
    }
}

/// Answers the current prompt with the first unconsumed answer among `candidates` the reducer
/// accepts; `false` when none does.
fn answer(
    replay: &mut GameState,
    end: &FrameEnd,
    items: &[PeriodItem],
    done: &mut [bool],
    candidates: std::ops::Range<usize>,
    choices: &mut Vec<PinnedDecision>,
    events: &mut Vec<GameEvent>,
) -> Result<bool, OfferRefusal> {
    for at in candidates.clone() {
        if done[at] {
            continue;
        }
        let item = &items[at];
        if !item.answers_prompt(replay) {
            continue;
        }
        if matches!(item.action, GameAction::TapForConvoke { .. }) {
            let convoked = convoke_choice(replay);
            if rebind_convoke(replay, events)?.is_some() {
                record_choice(choices, convoked)?;
                for convoke in candidates.clone() {
                    if matches!(items[convoke].action, GameAction::TapForConvoke { .. }) {
                        done[convoke] = true;
                    }
                }
                return Ok(true);
            }
            continue;
        }
        let chosen = item
            .cost_move
            .as_ref()
            .map_or(&[][..], |recorded| recorded.chosen.as_slice());
        // CR 603.3b + CR 733.2a: at a grown prompt the record's order answers by the triggers it
        // placed; any other prompt takes the recorded indices, as today. The keyed answer submits
        // no preference.
        let keyed = match &item.ordered {
            Some(recorded) => {
                let Some(prompt) = point_labels(replay) else {
                    continue;
                };
                grown_order(recorded, &prompt).map(|order| GameAction::OrderTriggers { order })
            }
            None => None,
        };
        let bypass_saved_orders = keyed.is_some();
        let action = keyed.unwrap_or_else(|| {
            rebind_cost_selection(&item.action, rebound(item, replay), chosen, replay)
        });
        // CR 701.23h + CR 733.2a: a take's searches find the cards its dialogue chose.
        let action = match (&item.action, &replay.waiting_for) {
            (
                GameAction::SelectCards { cards: recorded },
                WaitingFor::SearchChoice {
                    player,
                    library_owner,
                    ..
                },
            ) if !end.picks.is_empty() => {
                let library = replay.library_of(library_owner.unwrap_or(*player));
                match dialogue_selection(recorded, chosen, &end.picks, library, replay) {
                    Some(cards) => GameAction::SelectCards { cards },
                    None => continue,
                }
            }
            _ => action,
        };
        // CR 400.7 + CR 601.2h: in a run that asks only whether the plays can be made, a recorded
        // payment of objects the period minted, or the repetition minted and the replay lost, that
        // names one the prompt does not offer is made with the prompt's one payment, since the
        // frame may mint them in another order.
        let forced = match (&item.action, &action, &replay.waiting_for) {
            (
                GameAction::SelectCards { cards: recorded },
                GameAction::SelectCards { cards: named },
                WaitingFor::PayCost { choices, count, .. },
            ) if end.answers == UnaskedAnswers::Lapse
                && item.cost_move.is_some()
                && recorded.len() == *count
                && recorded.iter().all(|id| item.minted_before(*id, replay))
                && named.iter().any(|id| !choices.contains(id)) =>
            {
                replay.waiting_for.forced_cost_payment()
            }
            _ => None,
        };
        let action = forced.unwrap_or(action);
        let action = if end.departed(replay) {
            reaimed_attack(action, replay)
        } else {
            action
        };
        let offered = item
            .cost_move
            .as_ref()
            .and_then(|_| CostChoices::at(replay, &action));
        let choice = answered_choice(replay, &action);
        let searched = SearchAnswer::of(replay, &action);
        // CR 603.3b: the run keeps the record's order by the triggers it ordered.
        let ordered: Option<Vec<OrderKey>> = match &action {
            GameAction::OrderTriggers { order } => order_keys(replay)
                .map(|keys| order.iter().filter_map(|&i| keys.get(i).cloned()).collect()),
            _ => None,
        };
        let stepped = {
            let _bypass = bypass_saved_orders.then(crate::game::triggers::SavedOrdersBypass::enter);
            step(
                replay,
                item.seat,
                action,
                OfferRefusal::UnanswerablePrompt,
                events,
            )
        };
        match stepped {
            Ok(()) => {}
            // CR 514.1 + CR 733.2a: a recorded discard of cards no longer in hand is made by the
            // selection in a confirmer's run of a period whose discard is answered.
            Err(OfferRefusal::UnanswerablePrompt)
                if matches!(end.cleanup, CleanupBound::Answered { .. })
                    && recorded_discard(item) =>
            {
                let Some(selection) = cleanup_discard_selection(replay, items, end.holder) else {
                    continue;
                };
                let pin = cleanup_discard_pin(replay, items);
                step(
                    replay,
                    end.holder,
                    selection,
                    OfferRefusal::UnanswerablePrompt,
                    events,
                )?;
                done[at] = true;
                record_choice(choices, pin)?;
                return Ok(true);
            }
            Err(OfferRefusal::UnanswerablePrompt) => continue,
            Err(refusal) => return Err(refusal),
        }
        done[at] = true;
        end.searched.borrow_mut().extend(searched);
        if let Some(ordered) = ordered {
            let mut related = end.related.borrow_mut();
            if !related.contains(&ordered) {
                related.push(ordered);
            }
        }
        record_choice(choices, choice)?;
        if let (Some(recorded), Some(offered)) = (&item.cost_move, offered) {
            if offered.moved(replay).arrivals != recorded.arrivals {
                return Err(OfferRefusal::ArrivalDiverged);
            }
        }
        return Ok(true);
    }
    // CR 601.2h + CR 702.51a: a recorded payment the live board cannot repeat is made with the
    // creatures it can tap instead, as a recorded convoke is.
    let convoked = convoke_choice(replay);
    if rebind_convoke(replay, events)?.is_some_and(|tapped| tapped > 0) {
        record_choice(choices, convoked)?;
        return Ok(true);
    }
    Ok(false)
}

/// CR 733.2a: records `choice` as the next occurrence of its source and point, so each time a
/// cycle asks one source the same choice is a slot a declaration can name.
fn record_choice(
    choices: &mut Vec<PinnedDecision>,
    choice: Option<PinnedDecision>,
) -> Result<(), OfferRefusal> {
    if let Some(choice) = choice {
        let choice = choice
            .at_occurrence_among(choices)
            .ok_or(OfferRefusal::UnanswerablePrompt)?;
        choices.push(choice);
    }
    Ok(())
}

/// CR 702.51a: the convoke a replayed cast is about to pay, by the card cast.
fn convoke_choice(replay: &GameState) -> Option<PinnedDecision> {
    let pending = replay.pending_cast.as_ref()?;
    let card_id = replay.objects.get(&pending.object_id)?.card_id;
    Some(PinnedDecision::ConvokeTaps {
        slot: DecisionSlot::first(
            YieldTarget::AllCopies {
                card_id,
                trigger_description: None,
            },
            ChoicePoint::ConvokeTaps,
        ),
    })
}

/// CR 733.2a: the game choice `action` makes at the prompt in hand, as a declaration names it: a
/// target (CR 601.2c, CR 603.3d), a cost's tapped creatures (CR 601.2h), a mana color (CR 605.3a),
/// a "may" (CR 603.5), a proliferate set (CR 701.34a), or a set chosen at resolution (CR 608.2d);
/// `None` for any other answer.
fn answered_choice(replay: &GameState, action: &GameAction) -> Option<PinnedDecision> {
    let source = |id: ObjectId| object_decision_source(replay, id);
    let identities = |ids: &[ObjectId]| {
        ids.iter()
            .map(|id| source(*id).map(TargetPin::ByIdentity))
            .collect::<Option<Vec<_>>>()
            .filter(|pins| !pins.is_empty())
    };
    let set = |slot_source: ObjectId, point: ChoicePoint, targets: Option<Vec<TargetPin>>| {
        Some(PinnedDecision::Targets {
            slot: DecisionSlot::first(source(slot_source)?, point),
            targets: targets?,
        })
    };
    let announced = |slot_source: ObjectId, chosen: &[TargetRef]| {
        let targets = announced_target_pins(replay, chosen).filter(|pins| !pins.is_empty());
        set(slot_source, ChoicePoint::AnnouncedTarget, targets)
    };
    match (&replay.waiting_for, action) {
        (
            WaitingFor::TriggerTargetSelection {
                source_id: Some(slot_source),
                ..
            },
            GameAction::ChooseTarget { target },
        ) => announced(*slot_source, target.as_slice()),
        (
            WaitingFor::TriggerTargetSelection {
                source_id: Some(slot_source),
                ..
            },
            GameAction::SelectTargets { targets },
        ) => announced(*slot_source, targets),
        (WaitingFor::TargetSelection { pending_cast, .. }, GameAction::ChooseTarget { target }) => {
            announced(pending_cast.object_id, target.as_slice())
        }
        (
            WaitingFor::TargetSelection { pending_cast, .. },
            GameAction::SelectTargets { targets },
        ) => announced(pending_cast.object_id, targets),
        (
            WaitingFor::PayCost {
                kind: PayCostKind::TapCreatures { .. },
                resume: CostResume::ManaAbility { mana_ability },
                ..
            },
            GameAction::SelectCards { cards },
        ) => set(
            mana_ability.source_id,
            ChoicePoint::TapCost,
            identities(cards),
        ),
        (
            WaitingFor::EffectZoneChoice {
                source_id,
                is_cost_payment: false,
                ..
            },
            GameAction::SelectCards { cards },
        ) => set(*source_id, ChoicePoint::ResolutionSet, identities(cards)),
        (WaitingFor::ProliferateChoice { .. }, GameAction::SelectTargets { targets }) => set(
            replay.active_proliferate_frame()?.source_id,
            ChoicePoint::ProliferateSet,
            Some(proliferate_pins(replay, targets)).filter(|pins| !pins.is_empty()),
        ),
        (
            WaitingFor::OptionalEffectChoice { source_id, .. },
            GameAction::DecideOptionalEffect { accept },
        ) => Some(PinnedDecision::MayChoice {
            slot: DecisionSlot::first(source(*source_id)?, ChoicePoint::MayGate),
            take: if *accept {
                MayChoiceOption::Take
            } else {
                MayChoiceOption::Decline
            },
        }),
        (
            WaitingFor::ChooseManaColor {
                context: ManaChoiceContext::ManaAbility(pending),
                ..
            },
            GameAction::ChooseManaColor { choice, .. },
        ) => Some(PinnedDecision::ManaColor {
            slot: DecisionSlot::first(source(pending.source_id)?, ChoicePoint::ManaColor),
            color: pinnable_mana_color(choice)?,
        }),
        _ => None,
    }
}

/// The objects of `state` the period's plays cast: each cast card, and for a prepared copy cast,
/// the copy linked to its prepared permanent and the copy it cast, if that is still on the stack.
///
/// CR 723.3c + CR 400.7: each time the permanent becomes prepared its controller creates a new
/// copy of its prepare spell in exile, so a period that casts one and re-prepares the permanent
/// holds a different copy in each frame. The exiled copy is stripped only while its permanent is
/// prepared on the battlefield, since only then does CR 723.3c make it a function of that
/// permanent, which the frames still compare. CR 601.2a: the cast moves the copy to the stack,
/// where a frame taken before it resolves still holds it.
fn period_casts(state: &GameState, items: &[PeriodItem]) -> Vec<ObjectId> {
    use crate::game::effects::prepare::{
        is_retained_linked_prepared_copy, linked_prepared_copy_source,
    };
    let mut casts = Vec::new();
    for item in items {
        match item.action {
            GameAction::CastSpell { object_id, .. } => casts.push(object_id),
            GameAction::CastPreparedCopy { source } => casts.extend(
                state
                    .objects
                    .values()
                    .filter(|object| {
                        let linked = linked_prepared_copy_source(object) == Some(source)
                            && is_retained_linked_prepared_copy(state, object);
                        let cast = object.zone == crate::types::zones::Zone::Stack
                            && object.prepared_copy_source == Some(source);
                        linked || cast
                    })
                    .map(|object| object.id),
            ),
            _ => {}
        }
    }
    casts
}

/// The frame with every object the period cast removed, since a cast card returns where it
/// came from (CR 400.7), and its churning bookkeeping cleared.
pub(crate) fn normalize_cast_frame(state: &GameState, casts: &[ObjectId]) -> GameState {
    let mut normalized = frame_without(state, casts);
    clear_frame_bookkeeping(&mut normalized);
    normalized
}

/// [`normalize_cast_frame`] with the casts read from `state` itself, since a prepared copy cast
/// strips a different copy in each frame, and what `written` names stripped too: an object a
/// random outcome created, and a counter it changed (CR 705.1, CR 706.1).
fn normalize_period_frame(state: &GameState, items: &[PeriodItem], written: &Written) -> GameState {
    let mut stripped = period_casts(state, items);
    stripped.extend(written.created.iter().copied());
    let mut normalized = normalize_cast_frame(state, &stripped);
    for (id, counter) in &written.countered {
        if let Some(object) = normalized.objects.get_mut(id) {
            object.counters_mut(Reader::Bookkeeping).remove(counter);
        }
    }
    normalized
}

/// A span replayed twice from a priority frame: the stage the confirmer and the
/// mandatory-recurrence witness share.
struct ReplayedPeriod {
    holder: PlayerId,
    items: Vec<PeriodItem>,
    performance: Option<PeriodPerformance>,
    library_cost: Option<PlayLocus>,
    end: FrameEnd,
    choices: Vec<PinnedDecision>,
    #[cfg(any(test, feature = "test-support"))]
    performed: Vec<String>,
    s_n: GameState,
    s_n1: GameState,
    /// The frame the second cycle reached, or where it was refused.
    replay: GameState,
    second: CycleEnd,
    /// The outcome position each compared cycle starts from, when the replay drew an outcome.
    pinned: Option<u128>,
    /// The replayed cycles' events; the first compared cycle's start at `first_from`, the
    /// second's at `second_from`.
    events: Vec<GameEvent>,
    first_from: usize,
    second_from: usize,
    /// The first compared repetition's frames among those the caller recorded.
    first_frames: std::ops::Range<usize>,
    /// The first compared repetition's answers among the run's search answers.
    first_searches: std::ops::Range<usize>,
    /// Every frame above is read inside the probe.
    _probe: SimulationProbeGuard,
}

/// CR 117.3d + CR 733.2a: the frame a replay starts from, `holder`'s view with the standing-pass
/// overlays cleared, since the replay takes only the period's own passes.
fn replay_base(frame: &GameState, holder: PlayerId) -> GameState {
    without_standing_passes(crate::game::visibility::proposer_hidden_view(frame, holder))
}

/// CR 117.3d: `state` with its standing-pass overlays cleared.
fn without_standing_passes(mut state: GameState) -> GameState {
    crate::game::priority::clear_pass_automation_for_probe(&mut state);
    state
}

/// CR 405.5 + CR 608.1 + CR 400.7: the bottom of `frame`'s stack that `next` keeps unchanged,
/// where an entry is its id and the incarnation of the object at it.
fn stack_floor(frame: &GameState, next: &GameState) -> usize {
    frame
        .stack
        .iter()
        .zip(next.stack.iter())
        .take_while(|(a, b)| stack_key(frame, a) == stack_key(next, b))
        .count()
}

/// A stack entry's id and the incarnation of the object at it (CR 400.7).
type StackKey = (ObjectId, Option<u64>);

fn stack_key(state: &GameState, entry: &StackEntry) -> StackKey {
    let incarnation = state
        .objects
        .get(&entry.id)
        .map(|object| object.incarnation);
    (entry.id, incarnation)
}

/// CR 405.5 + CR 608.1: floors are measured on the frames the cover compares, and a refused cycle
/// keeps nothing.
fn period_floors(
    frames: [&GameState; 3],
    next: Option<&GameState>,
    normalize: impl Fn(&GameState) -> GameState,
) -> [usize; 3] {
    let [a, b, c] = frames.map(&normalize);
    let closing = next.map_or(0, |next| stack_floor(&c, &normalize(next)));
    [stack_floor(&a, &b), stack_floor(&b, &c), closing]
}

impl ReplayedPeriod {
    /// The repetitions of this period, up to the shortcut budget, that `frame` can represent,
    /// stepped from both replayed cycles; `None` when the whole budget fits. An engine limit, not
    /// a rules one — see `analysis::headroom`.
    fn representable_repetitions(&self, frame: &GameState) -> Option<u32> {
        let excursions = [
            PeriodExcursions::of_events(&self.events[..self.second_from]),
            PeriodExcursions::of_events(&self.events[self.second_from..]),
        ];
        PeriodExcursions::representable_repetitions(
            &excursions,
            frame,
            crate::game::engine::MAX_SHORTCUT_CYCLES,
        )
    }

    /// CR 701.23a + CR 733.2a: what the first compared repetition found in its holder's own
    /// library, and the repetitions the first replayed search's pool holds cards for, by name;
    /// `None` when no repetition found a card there. A name another card shares (CR 201.2a) only
    /// narrows the count.
    fn searched(&self) -> Option<(u32, SearchedLibrary)> {
        let searched = self.end.searched.borrow();
        let first = searched.first()?;
        let mut per_repetition = BTreeMap::new();
        for answer in &searched[self.first_searches.clone()] {
            for (name, picks) in &answer.picks {
                *per_repetition.entry(name.clone()).or_insert(0) += picks;
            }
        }
        // A shortcut's own bound, not a game comparison a repetition could record.
        let bound = crate::game::extremum::without_extremum_reads(|| {
            crate::game::extremum::least(
                (per_repetition.iter())
                    .map(|(name, picks)| first.pool.get(name).copied().unwrap_or(0) / picks),
            )
        })?;
        Some((
            bound,
            SearchedLibrary {
                owner: first.owner,
                per_repetition,
            },
        ))
    }

    /// Each replayed frame's floor; the closing frame's needs a third cycle.
    fn floors(&self) -> [usize; 3] {
        let mut next = self.replay.clone();
        if let Some(at) = self.pinned {
            next.rng.set_word_pos(at);
        }
        let third = self.end.repeat(
            &mut next,
            &self.items,
            &mut Vec::new(),
            None,
            &mut Vec::new(),
            None,
        );
        // CR 704.3 + CR 104.2a: a third cycle its holder won in closes the floors as one that came
        // round does.
        let closes = matches!(third, CycleEnd::CameRound | CycleEnd::HolderWon(_));
        period_floors(
            [&self.s_n, &self.s_n1, &self.replay],
            closes.then_some(&next),
            |state| normalize_period_frame(state, &self.items, &Written::NONE),
        )
    }
}

/// CR 733.2a: replays the span `span` of the current trace twice from `frame`, a priority frame;
/// the first cycle's refusal refuses, and the second's is kept for the reader. `confirming` is the
/// confirmer's cleanup verdict, whose runs select (`FrameEnd::confirming`); `frames`, when given,
/// records the replay's priority frames.
fn replay_period(
    frame: &GameState,
    span: NamedSpan,
    confirming: Option<CleanupBound>,
    mut frames: Option<&mut Vec<GameState>>,
) -> Result<ReplayedPeriod, OfferRefusal> {
    let WaitingFor::Priority { player: holder } = frame.waiting_for else {
        return Err(OfferRefusal::UnanswerablePrompt);
    };
    let Some(entries) = play_trace::span_entries(frame, span) else {
        return Err(OfferRefusal::NoRecurrence);
    };
    let body: Vec<TraceEntry> = entries
        .iter()
        .skip(span.start)
        .take(span.end - span.start)
        .cloned()
        .collect();
    if let Some(refusal) = seat_refusal(&body, holder) {
        return Err(refusal);
    }
    let PeriodRead { items, standing } = period_items(entries, span, frame);
    let standing_depth = period_standing(entries, span, frame);
    let performance = Some(PeriodPerformance::of(&body));
    let library_cost = library_cost_play(&body, frame);
    #[cfg(feature = "test-support")]
    crate::game::perf_counters::record_play_trace(|counters| counters.confirm_drives += 1);
    crate::game::perf_counters::record_period_confirm_replay();
    let probe = SimulationProbeGuard::enter();
    let mut s_n = replay_base(frame, holder);
    let end = match confirming {
        Some(cleanup) => FrameEnd::confirming(&s_n, holder, span.reach, standing_depth, cleanup),
        None => FrameEnd::of(&s_n, holder, span.reach, standing_depth),
    }
    .with_standing(standing);
    let mut replay = s_n.clone();
    let mut choices = Vec::new();
    let mut events = Vec::new();
    let recorded = |frames: &Option<&mut Vec<GameState>>| frames.as_ref().map_or(0, |f| f.len());
    let lead_in = replay_cycle_ordered(
        &mut replay,
        &items,
        &end,
        &mut choices,
        frames.as_deref_mut(),
        &mut events,
        None,
        None,
    );
    if let Some(frames) = frames.as_deref_mut() {
        frames.push(replay.clone());
    }
    let mut first_searches = 0..end.searched.borrow().len();
    // CR 705.1 + CR 706.1 + CR 400.7: cycles that drew different outcomes differ in what those
    // outcomes made, so the compared cycles start after a lead-in, under one outcome sequence.
    let pinned = (outcomes_admitted() && replay.rng.outcome_draws() != s_n.rng.outcome_draws())
        .then(|| s_n.rng.get_word_pos());
    let (mut first_from, mut first_frame) = (0, 0);
    #[cfg_attr(not(any(test, feature = "test-support")), allow(unused_variables))]
    let performed = match (lead_in, pinned) {
        (Ok(performed), None) => performed,
        // CR 104.2a + CR 733.2a: a won first repetition that drew no outcome offers one repetition.
        (Err(refusal), None)
            if replay.rng.outcome_draws() == s_n.rng.outcome_draws()
                && matches!(
                    stopped(&replay, holder, &end.seats, refusal.clone()),
                    CycleEnd::HolderWon(_)
                ) =>
        {
            Vec::new()
        }
        (Err(refusal), _) => return Err(refusal),
        (Ok(_), Some(at)) => {
            s_n = replay;
            s_n.rng.set_word_pos(at);
            replay = s_n.clone();
            choices.clear();
            (first_from, first_frame) = (events.len(), recorded(&frames));
            let performed = replay_cycle_ordered(
                &mut replay,
                &items,
                &end,
                &mut choices,
                frames.as_deref_mut(),
                &mut events,
                None,
                None,
            )?;
            if let Some(frames) = frames.as_deref_mut() {
                frames.push(replay.clone());
            }
            first_searches = first_searches.end..end.searched.borrow().len();
            performed
        }
    };
    let s_n1 = replay.clone();
    // CR 800.4a: a seat that left in the frame's first repetition leaves a board whose
    // repetitions are not the period the compared cycles repeat.
    if end.departed(&s_n1) && s_n1.game_end.is_none() {
        return Err(OfferRefusal::NoRecurrence);
    }
    if let Some(at) = pinned {
        replay.rng.set_word_pos(at);
    }
    let (second_from, second_frame) = (events.len(), recorded(&frames));
    let second = end.repeat(
        &mut replay,
        &items,
        &mut Vec::new(),
        frames.as_deref_mut(),
        &mut events,
        None,
    );
    if let Some(frames) = frames {
        frames.push(replay.clone());
    }
    Ok(ReplayedPeriod {
        holder,
        items,
        performance,
        library_cost,
        end,
        choices,
        #[cfg(any(test, feature = "test-support"))]
        performed,
        s_n,
        s_n1,
        replay,
        second,
        pinned,
        events,
        first_from,
        second_from,
        first_frames: first_frame..second_frame,
        first_searches,
        _probe: probe,
    })
}

/// CR 733.2a: every source a replay carried out, in the order the scan found it, with the
/// stretches the first compared repetition's frame pairs and events fill, which its statement names.
#[derive(Debug, Clone, Default)]
struct SourceScan {
    sources: Vec<ObjectId>,
    first: [std::ops::Range<usize>; 2],
}

impl SourceScan {
    /// Each stack entry's source that left the stack between two of `frames`, and each source an
    /// activation, replacement or mana ability event names, bookmarking the stretches the frame
    /// pairs inside `first_frames` and the events inside `first_events` fill.
    fn of(
        frames: &[GameState],
        events: &[GameEvent],
        first_frames: std::ops::Range<usize>,
        first_events: std::ops::Range<usize>,
    ) -> Self {
        let mut scan = Self::default();
        let (mut pairs, mut named) = (None, None);
        for (at, pair) in frames.windows(2).enumerate() {
            let from = scan.sources.len();
            scan.sources.extend(
                (pair[0].stack.iter())
                    .filter(|entry| !pair[1].stack.iter().any(|next| next.id == entry.id))
                    .map(|entry| entry.source_id),
            );
            if first_frames.start <= at && at + 1 < first_frames.end {
                pairs.get_or_insert(from..from).end = scan.sources.len();
            }
        }
        for (at, event) in events.iter().enumerate() {
            let (GameEvent::AbilityActivated { source_id, .. }
            | GameEvent::KeywordAbilityActivated { source_id, .. }
            | GameEvent::NinjutsuActivated { source_id, .. }
            | GameEvent::ReplacementApplied { source_id, .. }
            | GameEvent::ManaAbilityProduced { source_id, .. }) = event
            else {
                continue;
            };
            let from = scan.sources.len();
            scan.sources.push(*source_id);
            if first_events.contains(&at) {
                named.get_or_insert(from..from).end = scan.sources.len();
            }
        }
        scan.first = [pairs.unwrap_or_default(), named.unwrap_or_default()];
        scan
    }

    /// Every source carried out, once each, as certification reads them.
    fn all(&self) -> ExecutedSources {
        ExecutedSources {
            sources: self.sources.iter().copied().collect(),
            found: BTreeSet::new(),
        }
    }

    /// The first compared repetition's sources, once each, as its statement reads them.
    fn first(&self) -> ExecutedSources {
        ExecutedSources {
            sources: (self.first.iter())
                .flat_map(|stretch| &self.sources[stretch.clone()])
                .copied()
                .collect(),
            found: BTreeSet::new(),
        }
    }
}

/// How [`confirm`]'s sign match admitted the replayed pair.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Admission {
    /// The cover admitted it.
    Covered,
    /// The cover refused it and a crossing between its repetitions explains it (CR 614.1a).
    Crossing,
}

/// CR 733.2a: confirms the span `span` of the current trace as a period `frame`'s priority
/// holder may propose to repeat.
pub(crate) fn confirm(frame: &GameState, span: NamedSpan) -> Result<Confirmation, OfferRefusal> {
    let _work = CheckedWork::ask();
    use crate::analysis::decision_template::IterationCount::Fixed;
    let confirmation = confirm_replay(frame, span)?;
    match &confirmation.bounded {
        // CR 733.2a: a loop its holder survives no repetition of is not proposed.
        Some(parts) if parts.schema.iteration_count == Fixed(0) => Err(OfferRefusal::NoRecurrence),
        _ => Ok(confirmation.answered_by(frame)),
    }
}

fn confirm_replay(frame: &GameState, span: NamedSpan) -> Result<Confirmation, OfferRefusal> {
    // The recorded span keeps no frames, so the cleanup verdict is read on the confirming frame.
    let mut frames = Vec::new();
    let replayed = replay_period(
        frame,
        span,
        Some(crate::analysis::resource::cleanup_discard_bound(frame)),
        Some(&mut frames),
    )?;
    let representable = replayed.representable_repetitions(frame);
    // CR 701.23a: a repetition the record holds no card for is not one the frame represents.
    let (representable, searched) = match replayed.searched() {
        Some((bound, searched)) => (
            Some(representable.map_or(bound, |fits| fits.min(bound))),
            Some(searched),
        ),
        None => (representable, None),
    };
    // CR 405.5 + CR 608.1: the cover reads the floors the replayed frames keep.
    let floors = replayed.floors();
    let ReplayedPeriod {
        holder,
        items,
        performance,
        library_cost,
        end,
        mut choices,
        #[cfg(any(test, feature = "test-support"))]
        performed,
        s_n,
        s_n1,
        replay,
        second,
        pinned: _,
        events,
        first_from,
        second_from,
        first_frames,
        first_searches: _,
        _probe,
    } = replayed;
    let departure_certified =
        certify_instructed_library_departure(&s_n, &s_n1, [&s_n, &s_n1], holder);
    let judged =
        (departure_certified.as_ref()).map(|certified| FiredTrigger::relieved(certified, &s_n1));
    // CR 603.3d + CR 733.2a: the confirmer's selections, its floors' third cycle included, are
    // points the offer publishes.
    for pin in end.announced.borrow().iter() {
        record_choice(&mut choices, Some(pin.clone()))?;
    }
    let ended_points = s_n1
        .game_end
        .is_some()
        .then(|| {
            pinned_decisions_to_points(&choices, frame, holder)
                .ok_or(OfferRefusal::UnanswerablePrompt)
        })
        .transpose()?;
    let scan = SourceScan::of(&frames, &events, first_frames, first_from..second_from);
    let executed = ExecutedSources {
        found: (end.searched.borrow().iter())
            .flat_map(|answer| answer.found.iter().copied())
            .collect(),
        ..scan.all()
    };
    let (before, after) = (&s_n, &s_n1);
    let stated_as = move |next: Option<GameState>| StatedRepetition {
        before: before.clone(),
        after: after.clone(),
        next,
        sources: scan,
        holder,
    };
    // CR 104.2a + CR 733.2a: the holder won in the first repetition, so that one repetition is the
    // count the offer states.
    if let Some(points) = ended_points {
        let mut count = Count::new(0, None);
        count.note(seats(&s_n), &s_n1, &second, 0);
        let ending = counted_ending(holder, &s_n, &events[..second_from], &second)
            .map(|kind| (kind, holder));
        let stated = stated_as(None);
        let pair = Box::new([s_n, s_n1]);
        let (suggested, repetitions) = (count.survived(holder), count.repetitions());
        let parts = counted_offer(
            [&pair[0], &pair[1]],
            points,
            suggested,
            repetitions,
            ending,
            holder,
        );
        return Ok(Counted {
            items,
            choices,
            performance,
            reach: span.reach,
            standing_depth: end.standing_depth,
            departures: count.departures,
            libraries: count.libraries,
            pair,
            records: Vec::new(),
            #[cfg(any(test, feature = "test-support"))]
            performed,
            parts,
            judged,
            walked_until: None,
            searched,
        }
        .stated(stated));
    }
    // A period whose second cycle did not come round has one pair of frames, read as any pair is;
    // CR 800.4a: so has one a seat left in, whose pair spans a board change.
    let both_cycles = second == CycleEnd::CameRound && !end.departed(&replay);
    let (prior, current) = if both_cycles {
        (&s_n1, &replay)
    } else {
        (&s_n, &s_n1)
    };
    let verdict = certify_object_growth_frames(
        [&s_n, &s_n1, current],
        |state| normalize_period_frame(state, &items, &Written::NONE),
        holder,
        Some(floors),
        Some(&executed),
    );
    let certification = std::cell::OnceCell::new();
    let certified = || {
        certification
            .get_or_init(|| {
                crate::analysis::repetition_delta::certify(
                    [&s_n, &s_n1, current],
                    |state| normalize_period_frame(state, &items, &Written::NONE),
                    holder,
                )
            })
            .as_ref()
    };
    // CR 733.2a: one count per offer. Something of its proposer's own falling makes the period
    // the counting replay's; any other period with a loss axis is the threshold authority's.
    // A spend verdict asks the sign check only for its refusals.
    let sign = match (&verdict, verdict.certifies()) {
        (ObjectGrowthVerdict::Spend, _) => {
            period_sign_check(prior, current, holder, library_cost).map(|_| PeriodSign::Spend)
        }
        (
            ObjectGrowthVerdict::FodderGrowth(_) | ObjectGrowthVerdict::ResourceRecurrence(_),
            true,
        ) => period_sign_check(prior, current, holder, library_cost),
        (
            ObjectGrowthVerdict::FodderGrowth(_) | ObjectGrowthVerdict::ResourceRecurrence(_),
            false,
        ) => Err(OfferRefusal::Cover(verdict.clone())),
    };
    let sign = match sign {
        // CR 701.17b: the first cycle milled what the library held; the second cycle's empty mill
        // is the library running out, not the period.
        Err(OfferRefusal::NoAxis)
            if second == CycleEnd::CameRound
                && departure_certified.as_ref().is_some_and(|certified| {
                    certified.per_victim.keys().any(|&seat| {
                        s_n1.players
                            .iter()
                            .any(|player| player.id == seat && player.library.is_empty())
                    })
                }) =>
        {
            period_sign_check(&s_n, &s_n1, holder, library_cost)
        }
        // CR 603.5 + CR 104.4b: a period of answers alone, one of them optional, is no mandatory
        // loop, so it is a finite proposal with its answers pinned (CR 733.2a) that each other
        // player may shorten (CR 733.2b).
        Err(OfferRefusal::NoAxis)
            if play_trace::span_entries(frame, span).is_some_and(|entries| {
                let body = || entries.iter().skip(span.start).take(span.end - span.start);
                !body().any(|entry| matches!(entry.kind, EntryKind::Play { .. }))
                    && body().any(optional_choice)
            }) =>
        {
            Ok(PeriodSign::Unbounded(Box::new((
                ResourceVector::period(prior, current),
                None,
            ))))
        }
        sign => sign,
    };
    // CR 800.4a + CR 733.2a: a loss period another seat left in, its holder still in the game, is
    // the threshold authority's, read on its first cycle alone, however its second cycle ended: it
    // may have stopped at a board the record does not answer, such as a target announced among the
    // remaining seats (CR 603.3d + CR 601.2c). A cycle its holder left in is counted by replay.
    let loss_departed = matches!(sign, Ok(PeriodSign::LossAxis(_)))
        && end.departed(&replay)
        && crate::game::players::is_alive(&replay, holder);
    // CR 608.2c: the two replayed repetitions' priority frames, the second's absent when a seat
    // left in it (CR 800.4a); every reader of a difference between the repetitions reads these.
    let repetition_frames = std::cell::OnceCell::new();
    let repetitions = || {
        repetition_frames
            .get_or_init(|| {
                let cycle_frames = |from: &GameState| {
                    let mut frames = Vec::new();
                    replay_cycle(
                        &mut from.clone(),
                        &items,
                        &end,
                        &mut Vec::new(),
                        Some(&mut frames),
                        &mut Vec::new(),
                    )
                    .map(|_| frames)
                };
                let second_frames = if end.departed(&replay) {
                    None
                } else {
                    Some(cycle_frames(&s_n1)?)
                };
                Ok((cycle_frames(&s_n)?, second_frames))
            })
            .as_ref()
            .map_err(OfferRefusal::clone)
    };
    let crossing = || {
        repetitions().is_ok_and(|(first, second)| {
            second
                .as_ref()
                .is_some_and(|second| crossing_explains(first, second))
        })
    };
    // CR 104.2a + CR 733.2a: a second cycle the game ended in with its holder the winner was
    // performed, so the counting replay counts the period.
    let (sign, admission) = match (sign, &second) {
        (Ok(PeriodSign::Unbounded(_) | PeriodSign::LossAxis(_)), CycleEnd::HolderWon(_)) => {
            (Ok(PeriodSign::Spend), Admission::Covered)
        }
        // CR 733.2a: so was a second cycle stopped where the count ends, a repetition the counting
        // replay counts but does not offer; that cycle's pair compares a frame with itself, so the
        // cover is read on the first pair alone.
        (
            Err(OfferRefusal::Cover(_)) | Ok(PeriodSign::Unbounded(_) | PeriodSign::LossAxis(_)),
            CycleEnd::HolderLeft(_) | CycleEnd::HolderCleanup(_) | CycleEnd::Departed(_),
        ) if first_pair_certifies(&verdict) && !loss_departed => (
            period_sign_check(&s_n, &s_n1, holder, library_cost).map(|_| PeriodSign::Spend),
            Admission::Covered,
        ),
        // CR 614.1a + CR 614.15 + CR 733.2a: a conditional multiplier that crosses between the
        // replayed repetitions explains a pair the cover did not certify, so the period is signed.
        (
            Err(OfferRefusal::Cover(
                ObjectGrowthVerdict::ResourceRecurrence(None)
                | ObjectGrowthVerdict::FodderGrowth(_),
            )),
            _,
        ) if crossing() => (
            period_sign_check(prior, current, holder, library_cost),
            Admission::Crossing,
        ),
        (sign, _) => (sign, Admission::Covered),
    };
    let multiplies_itself = derived_fodder_classes(&s_n, &s_n1).is_some_and(|classes| {
        (classes.iter()).any(|(class, _)| admitted_only_as_self_multiplying(class))
    });
    // CR 733.2a: a period whose second repetition resolves more than its first, as one whose
    // self-copying tokens each trigger again, grows past the last repetition every time.
    let grows_each_time = second == CycleEnd::CameRound
        && super::engine_resolve_batch::stack_resolved_count(&events[second_from..])
            > super::engine_resolve_batch::stack_resolved_count(&events[first_from..second_from]);
    // A pair a crossing explains is the loss arm's to count.
    if multiplies_itself
        && grows_each_time
        && matches!(sign, Ok(PeriodSign::LossAxis(_)))
        && !crossing()
    {
        return Err(OfferRefusal::UncertifiedMultiplier);
    }
    // CR 614.1a + CR 614.15: a growth the replayed repetitions' crossing or cleanup onset
    // explains is read from the first repetition alone.
    let explained_growth = std::cell::Cell::new(false);
    let until = || stated_until(both_cycles && !explained_growth.get(), certified(), current);
    // CR 707.2 + CR 733.2a: a certified law counts a self-multiplying period in closed form.
    let multiplying = (multiplies_itself && matches!(sign, Ok(PeriodSign::Unbounded(_))))
        .then(|| certified().and_then(|certified| certified.object_law()))
        .flatten();
    let growth_read =
        verdict == ObjectGrowthVerdict::ResourceRecurrence(Some(RecurrenceCover::GrowthRead));
    // CR 733.2a: a loop that "repeats a specified number of times" is offered at a count its take
    // performs, so only performing a period that grows each time, or grows what a static reads
    // (CR 613.4c), without a certified law, counts the repetitions a take reaches: it is the
    // counting replay's, as a spend is.
    let sign = match sign {
        // CR 701.54c + CR 733.2a: a take of a period in which the Ring tempts a player, and which
        // nothing certifies, performs every repetition, so one that nothing ends is refused.
        Ok(PeriodSign::Unbounded(_))
            if both_cycles
                && s_n.ring_tempt_count != s_n1.ring_tempt_count
                && certified().is_none() =>
        {
            Err(OfferRefusal::Cover(
                ObjectGrowthVerdict::ResourceRecurrence(None),
            ))
        }
        Ok(PeriodSign::Unbounded(_))
            if growth_read || (multiplying.is_none() && grows_each_time) =>
        {
            Ok(PeriodSign::Spend)
        }
        sign => sign,
    };
    // Only a spend, or a loss period a seat left in, reads past a period that stopped after one
    // repetition.
    if let (Ok(PeriodSign::Unbounded(_) | PeriodSign::LossAxis(_)) | Err(_), Some(stopped)) =
        (&sign, second.refusal().filter(|_| !loss_departed))
    {
        return Err(stopped.clone());
    }
    // CR 733.2a + CR 118.3: the count is the repetitions the reducer performs, and the offer
    // states no other.
    let count_by_replay = |choices: &[PinnedDecision],
                           limit: u32|
     -> Result<Counted, OfferRefusal> {
        let mut choices = choices.to_vec();
        replay_cycle(
            &mut prior.clone(),
            &items,
            &end,
            &mut Vec::new(),
            None,
            &mut Vec::new(),
        )?;
        let pair = Box::new([prior.clone(), current.clone()]);
        // CR 734.1: no replayed cast is ever taken back.
        let _take = crate::game::engine_casting::ConfirmedTakeGuard::enter();
        // CR 401.2: the hidden cards each repetition moves are charged to the holder.
        let mut count = Count::new(
            0,
            Some(Charge {
                seat: holder,
                charged: 0,
                rate: (0, 0),
            }),
        );
        let charge = |before: &GameState, after: &GameState| {
            departure_charge(&library_ids(before), after, holder)
        };
        count.note(
            seats(&s_n),
            &s_n1,
            &CycleEnd::CameRound,
            charge(&s_n, &s_n1),
        );
        let mut last = second.clone();
        let mut last_events = events[second_from..].to_vec();
        let mut performed_on = None;
        let mut started = None;
        let mut survival = Survival::default();
        if count.note(seats(&s_n1), &replay, &last, charge(&s_n1, &replay)) {
            let run = TakeRun(end.clone());
            let repetition = Repetition {
                run: &run,
                items: &items,
                outcomes: Outcomes::Refused,
                declared: None,
                frame: Frame::HolderView,
                charge: count.charge.map(|charge| (charge.seat, charge.charged)),
                starts: crate::game::period_batch::Starts::KeepLast,
            };
            let mut on = replay.clone();
            let mut counted = crate::game::period_batch::perform(
                &mut on,
                &repetition,
                count.repetitions(),
                crate::game::period_batch::Until::Count(limit.saturating_sub(count.repetitions())),
                None,
            );
            (last, last_events) = (
                counted.last.clone(),
                std::mem::take(&mut counted.last_events),
            );
            started = counted.started.take();
            survival = std::mem::take(&mut counted.survival);
            count.extend(counted);
            performed_on = Some(on);
            // CR 603.3d + CR 733.2a: the counting run's own selections are points too.
            let confirmed = end.announced.borrow().len();
            for pin in run.0.announced.borrow().iter().skip(confirmed) {
                record_choice(&mut choices, Some(pin.clone()))?;
            }
        }
        let points = pinned_decisions_to_points(&choices, frame, holder)
            .ok_or(OfferRefusal::UnanswerablePrompt)?;
        let ended_on = performed_on.as_ref().unwrap_or(&replay);
        let start = (started.as_ref()).map_or((1, &s_n1), |start| (start.index, &start.state));
        // The two measured repetitions stand at the second.
        let held = [Some(start), Some((survival.stands_at.max(2), ended_on))];
        let most = count.survived(holder);
        let ask = || {
            (end.survived(&s_n, &items, None, most, held, &survival))
                .unwrap_or_else(|| leave_to_take(most))
        };
        let stop = defender_stop(&items, ended_on, None, &last, count.repetitions());
        let survived = stop.is_none().then(ask);
        // CR 508.1b + CR 733.2a: a defender the record cannot name is the proposal's; each
        // candidate's declaration is performed under the counting replay's
        // charge, and the one its proposer outlives furthest is published with its record.
        let recorded_run = DefenderRun {
            declared: choices.to_vec(),
            reach: (survived.unwrap_or(0), count.repetitions()),
            stop,
            others: Vec::new(),
            winner: matches!(last, CycleEnd::HolderWon(_)).then_some(holder),
            offer: None,
        };
        let mut performances = Performances::new(
            &s_n,
            &items,
            span.reach,
            end.standing_depth,
            holder,
            Some(holder),
        );
        let kept = outlived_run(recorded_run, &mut |declared: Vec<PinnedDecision>, asked| {
            performances.asked = asked;
            let points = pinned_decisions_to_points(&declared, frame, holder)?;
            let template = crate::game::engine::pin_observed_declaration(
                frame,
                holder,
                &points,
                &[],
                &declared,
            )?;
            let (record, stop, [repetitions, survived], libraries) = performances.perform(
                Some(&template),
                crate::game::period_batch::Until::Count(limit),
            );
            let mut parts = counted_offer(
                [&s_n, &s_n1],
                points,
                survived,
                repetitions,
                record.ending,
                holder,
            );
            parts.declaration = Some(crate::game::engine::build_bounded_declaration(
                frame,
                holder,
                &parts.schema,
                parts.certificate.per_cycle.as_ref(),
                &declared,
                &[],
                &crate::analysis::decision_template::IterationCount::Fixed(survived),
            )?);
            Some(DefenderRun {
                declared,
                reach: (survived, repetitions),
                stop,
                others: Vec::new(),
                winner: record.ending.map(|(_, winner)| winner),
                offer: Some((parts, record, libraries)),
            })
        });
        if let Some((parts, record, libraries)) = kept.offer {
            let walked_until =
                performances.walked_until(frame, &kept.declared, &choices, record.reach);
            return Ok(Counted {
                walked_until,
                items: items.clone(),
                choices: kept.declared,
                performance,
                reach: span.reach,
                standing_depth: end.standing_depth,
                departures: record.departures.clone(),
                libraries,
                pair,
                records: vec![record],
                #[cfg(any(test, feature = "test-support"))]
                performed: performed.clone(),
                parts,
                judged: judged.clone(),
                searched: searched.clone(),
            });
        }
        let parts = counted_offer(
            [&s_n, &s_n1],
            points,
            survived.unwrap_or_else(ask),
            count.repetitions(),
            counted_ending(holder, &s_n, &last_events, &last).map(|kind| (kind, holder)),
            holder,
        );
        Ok(Counted {
            items: items.clone(),
            choices: choices.to_vec(),
            performance,
            reach: span.reach,
            standing_depth: end.standing_depth,
            departures: count.departures,
            libraries: count.libraries,
            pair,
            records: Vec::new(),
            #[cfg(any(test, feature = "test-support"))]
            performed: performed.clone(),
            parts,
            judged: judged.clone(),
            walked_until: None,
            searched: searched.clone(),
        })
    };
    let mut performed_reaches = Vec::new();
    let mut recorded = None;
    let mut walked_until = None;
    let (delta, departure, bounded, counted_by) = match sign {
        Err(refusal) => return Err(refusal),
        Ok(PeriodSign::Unbounded(unbounded)) => {
            let (delta, departure) = *unbounded;
            (delta, departure, None, CountedBy::Threshold)
        }
        // CR 704.5a + CR 733.2a: a loss period may be repeated only up to the threshold crossings
        // the authority measures on its replayed frames, and is offered at the count its
        // proposer outlives under its published declaration.
        Ok(PeriodSign::LossAxis(unbounded)) => {
            let (first_frames, second_frames) = repetitions()?;
            let repetition_growth = match second_frames {
                Some(second) => crate::analysis::resource::repetition_growth(
                    &first_frames.iter().collect::<Vec<_>>(),
                    &second.iter().collect::<Vec<_>>(),
                    holder,
                ),
                None => Default::default(),
            };
            let grows = !repetition_growth.delta.is_zero()
                || !repetition_growth.seat_life_charge.is_empty();
            let growth_read = grows && growth_read;
            // CR 614.1a + CR 614.15 + CR 733.2a: a conditional multiplier that crosses between the
            // replayed repetitions is counted by performance, from the first repetition's frames.
            let turn_cycle = verdict
                == ObjectGrowthVerdict::ResourceRecurrence(Some(RecurrenceCover::TurnCycle));
            // CR 514.1: with the discard answered and a hand bound of 1, the first replayed
            // repetition is the last without a cleanup discard and the second makes the first,
            // so their difference is the discard's onset, which every later repetition repeats.
            let discard_onset = turn_cycle
                && matches!(end.cleanup, CleanupBound::Answered { .. })
                && CleanupPair::measure(first_frames, holder)
                    .and_then(|pair| pair.repetitions(&s_n, holder))
                    == Some(1);
            let explained = grows
                && !growth_read
                && (discard_onset
                    || second_frames
                        .as_ref()
                        .is_some_and(|second| crossing_explains(first_frames, second)));
            explained_growth.set(explained);
            // CR 733.2a: the two replayed repetitions charge differently, and only a cover that
            // certified the growth (CR 613.4c) makes that difference repeat; any other is performed.
            if grows && !growth_read && !explained {
                return count_by_replay(&choices, crate::game::engine::MAX_SHORTCUT_CYCLES)
                    .map(|counted| counted.stated(stated_as(None)));
            }
            let frames = match second_frames {
                Some(second_frames) if !grows => second_frames,
                _ => first_frames,
            };
            // CR 514.1: a turn-cycle period's count is bounded by its cleanup discard, unless the
            // proposal answers it (CR 733.2a).
            let discard_pin = cleanup_discard_pin(frame, &items)
                .filter(|_| matches!(end.cleanup, CleanupBound::Answered { .. }));
            let cleanup = turn_cycle
                .then(|| CleanupPair::measure(frames, holder))
                .flatten()
                .map(|pair| CleanupPair {
                    discard: if discard_pin.is_some() {
                        end.cleanup
                    } else {
                        CleanupBound::Bounds
                    },
                    ..pair
                });
            if let Some(pin) = discard_pin.filter(|_| {
                cleanup.is_some()
                    && !choices
                        .iter()
                        .any(|pin| matches!(pin, PinnedDecision::CleanupDiscard { .. }))
            }) {
                choices.push(pin);
            }
            let (takes, orders) = if growth_read {
                ((Vec::new(), Vec::new()), Vec::new())
            } else {
                measure_seat_takes(frame, holder, &s_n, &items, &end, frames, &choices)
            };
            // CR 733.2a + CR 616.1e: a replacement order the record never made is a choice the
            // proposal names, so each order is declared, measured and performed, and the offer
            // publishes whichever reaches furthest.
            let mut runs = vec![(choices.clone(), takes)];
            for order in orders {
                let mut declared = choices.clone();
                declared.extend(order);
                let (takes, _) =
                    measure_seat_takes(frame, holder, &s_n, &items, &end, frames, &declared);
                runs.push((declared, takes));
            }
            let reach = |parts: &BoundedOfferParts| match parts.schema.iteration_count {
                crate::analysis::decision_template::IterationCount::Fixed(n) => n,
                crate::analysis::decision_template::IterationCount::WithoutEnd => 0,
            };
            type Offer = (
                BoundedOfferParts,
                Vec<PerformedReach>,
                Option<PerformedReach>,
                crate::analysis::resource::MeasuredTakes,
            );
            let growth = || {
                if growth_read {
                    repetition_growth.clone()
                } else {
                    Default::default()
                }
            };
            let mut performances =
                Performances::new(&s_n, &items, span.reach, end.standing_depth, holder, None);
            if runs.len() > 1 {
                performances.asked = Asked::Every;
            }
            let mut best: Option<DefenderRun<Offer>> = None;
            for (run, (declared, takes)) in runs.into_iter().enumerate() {
                let offered = match replay_bounded_offer(
                    frame,
                    holder,
                    frames,
                    &declared,
                    cleanup,
                    growth(),
                    takes.clone(),
                ) {
                    // A declared order the offer cannot state leaves the record's offer standing.
                    Err(_) if run > 0 => continue,
                    offered => offered?,
                };
                let Some(mut parts) = offered else {
                    continue;
                };
                let (reaches, record, stop, others) =
                    perform_published(&mut parts, &mut performances);
                let reach = (reach(&parts), parts.schema.deliverable_capacity);
                if best.as_ref().is_none_or(|kept| reach > kept.reach) {
                    best = Some(DefenderRun {
                        declared,
                        reach,
                        stop,
                        others,
                        winner: parts.predicted_winner,
                        offer: (parts, reaches, record, takes),
                    });
                }
            }
            // CR 508.1b + CR 733.2a: the defenders the record cannot name are the proposal's, each
            // declared and performed as the kept run's choices were.
            let best = best.map(|kept| {
                let takes = kept.offer.3.clone();
                outlived_run(kept, &mut |declared: Vec<PinnedDecision>, asked| {
                    performances.asked = asked;
                    let mut parts = replay_bounded_offer(
                        frame,
                        holder,
                        frames,
                        &declared,
                        cleanup,
                        growth(),
                        takes.clone(),
                    )
                    .ok()??;
                    // The walk's own choices answer their slots in every declaration the offer
                    // performs, where a charged slot would otherwise take its observed aim.
                    let walked: Vec<&PinnedDecision> = declared
                        .iter()
                        .filter(|pin| !choices.contains(pin))
                        .collect();
                    for template in [
                        parts.declaration.as_mut(),
                        parts.schema.suggested_declaration.as_mut(),
                        parts.other_suggestion.as_mut(),
                    ]
                    .into_iter()
                    .flatten()
                    {
                        for pinned in &mut template.decisions {
                            if let Some(pin) = walked.iter().find(|pin| pin.slot() == pinned.slot())
                            {
                                *pinned = (*pin).clone();
                            }
                        }
                    }
                    let (reaches, record, stop, others) =
                        perform_published(&mut parts, &mut performances);
                    Some(DefenderRun {
                        declared,
                        reach: (reach(&parts), parts.schema.deliverable_capacity),
                        stop,
                        others,
                        winner: parts.predicted_winner,
                        offer: (parts, reaches, record, takes.clone()),
                    })
                })
            });
            // CR 614.1a + CR 733.2a: a condition the threshold road reads only at its frames may
            // cross inside its horizon, so a period with an in-class read is also counted by
            // performance, and that count is published when it reaches further.
            if !in_class_reads(first_frames.iter().chain(second_frames.iter().flatten())).is_empty()
            {
                // The life series' engine limit binds here too: a saturated life total is performed.
                let limit = repetition_budget(
                    frame,
                    &ResourceVector::period(&s_n, &s_n1),
                    &repetition_growth.delta,
                    None,
                );
                let counted = count_by_replay(&choices, limit)
                    .map(|counted| (reach(&counted.parts), counted));
                match (&best, counted) {
                    (None, counted) if explained => {
                        return counted.map(|(_, counted)| counted.stated(stated_as(None)));
                    }
                    (Some(kept), Ok((count, counted)))
                        if count > kept.reach.0 && count <= limit =>
                    {
                        return Ok(counted.stated(stated_as(None)));
                    }
                    _ => {}
                }
            }
            match best.map(|kept| {
                walked_until =
                    performances.walked_until(frame, &kept.declared, &choices, kept.reach.0);
                choices = kept.declared;
                let (parts, reaches, record, _) = kept.offer;
                (parts, reaches, record)
            }) {
                Some((parts, reaches, record)) => {
                    (performed_reaches, recorded) = (reaches, record);
                    let delta = ResourceVector::period(prior, current);
                    (delta, None, Some(parts), CountedBy::Threshold)
                }
                // CR 733.2a: the unbounded road states no growth, so a growing period is performed.
                None if grows => {
                    return count_by_replay(&choices, crate::game::engine::MAX_SHORTCUT_CYCLES)
                        .map(|counted| counted.stated(stated_as(None)));
                }
                // No threshold: the unbounded road's.
                None => {
                    let (delta, departure) = *unbounded;
                    (delta, departure, None, CountedBy::Threshold)
                }
            }
        }
        Ok(PeriodSign::Spend) => {
            return count_by_replay(&choices, crate::game::engine::MAX_SHORTCUT_CYCLES)
                .map(|counted| counted.stated(stated_as(None)));
        }
    };
    let added_per_repetition = if bounded.is_none() {
        ResourceVector::delta(&ResourceVector::period(&s_n, &s_n1), &delta)
    } else {
        ResourceVector::default()
    };
    let mut counted_whole = false;
    if bounded.is_none() {
        let budget = repetition_budget(
            frame,
            &delta.advanced_by(&added_per_repetition, -1),
            &added_per_repetition,
            multiplying,
        )
        .min(representable.unwrap_or(crate::game::engine::MAX_SHORTCUT_CYCLES));
        let horizon = budget.saturating_sub(if both_cycles { 2 } else { 1 });
        use crate::analysis::repetition_delta::{foreign_breakpoint, ForeignCrossing};
        use crate::analysis::resource::cost_modifier_reads_changed_projected_resource;
        // CR 733.2a: an unbounded offer holds only as far as its repetitions stay the same, so they
        // are checked as far as the ask's work goes; a crossing on the loop's own axes keeps the
        // unbounded certificate.
        // CR 601.2f: a price that moves is paid by performing.
        let counts =
            match certified().map(|certified| foreign_breakpoint(certified, current, horizon)) {
                Some(ForeignCrossing::At(_)) => true,
                Some(ForeignCrossing::Clear) => multiplying.is_none(),
                Some(ForeignCrossing::Unread) => {
                    multiplying.is_none() || admission == Admission::Crossing
                }
                // `multiplying` needs a certified delta.
                None => !multiplies_itself || admission == Admission::Crossing,
            } || cost_modifier_reads_changed_projected_resource(&s_n, &s_n1);
        if counts {
            let counted = count_by_replay(&choices, budget)?;
            let reached = match counted.parts.schema.iteration_count {
                crate::analysis::decision_template::IterationCount::Fixed(n) => n,
                crate::analysis::decision_template::IterationCount::WithoutEnd => 0,
            };
            if reached < budget {
                return Ok(counted.stated(stated_as(None)));
            }
            counted_whole = true;
        }
    }
    // CR 707.2 + CR 733.2a: a multiplying period's repetitions each move more than the last, so
    // no fixed per-repetition delta states it.
    let stated = stated_as(
        (bounded.is_none() && multiplying.is_none() && both_cycles).then(|| replay.clone()),
    );
    let stated_until = earlier(until(), walked_until);
    Ok(Confirmation {
        period: ConfirmedPeriod {
            items,
            reach: span.reach,
            standing_depth: end.standing_depth,
            choices,
            counted_by,
            performance,
            performed: performed_reaches,
            recorded,
            outcomes: Outcomes::Refused,
            receipts: AnswerReceipts::default(),
            standing: StandingAnswers::default(),
            judged,
            stated_until,
            seats: BTreeSet::new(),
            searched,
            suggested: SuggestedCount::of(bounded.is_some() || counted_whole),
        },
        frames: Box::new([s_n1, replay]),
        delta,
        growth: added_per_repetition,
        departure,
        #[cfg(any(test, feature = "test-support"))]
        performed,
        bounded,
        multiplying,
        representable,
        stated,
    })
}

/// CR 733.2a + CR 733.1b: the first repetition, counted from the offer (1 is its first), that the
/// offer's statement does not describe: the second where it states the first repetition alone
/// (`states_second` false); else the first breakpoint `certified` names after `current`, the frame
/// after the second replayed repetition; else the first past the two measured repetitions.
fn stated_until(
    states_second: bool,
    certified: Option<&crate::analysis::repetition_delta::CertifiedDelta>,
    current: &GameState,
) -> Option<u32> {
    if !states_second {
        return Some(2);
    }
    match certified {
        Some(certified) => crate::analysis::repetition_delta::first_breakpoint(
            certified,
            current,
            crate::game::engine::MAX_SHORTCUT_CYCLES,
        )
        .map(|breakpoint| breakpoint + 2),
        None => Some(3),
    }
}

/// The earlier of two repetition bounds, `None` being no bound.
fn earlier(a: Option<u32>, b: Option<u32>) -> Option<u32> {
    match (a, b) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    }
}

/// CR 733.2a: one repetition's published signature terms — `first` the offer's first repetition's
/// frames and `second`, when it came round, the next one's, whose difference is the growth.
fn period_signature(
    state: &GameState,
    first: [&GameState; 2],
    second: Option<[&GameState; 2]>,
    holder: PlayerId,
) -> crate::analysis::resource::PeriodicDelta {
    let (delta, hidden_charge) = ResourceVector::published_period(first[0], first[1], holder);
    let growth = second
        .map(|second| crate::analysis::resource::repetition_growth(&first, &second, holder))
        .unwrap_or_default();
    crate::analysis::resource::PeriodicDelta {
        delta,
        growth: growth.delta,
        hidden_charge,
        hidden_charge_growth: growth.hidden_charge,
        instructed_mills: crate::analysis::resource::period_instructed_mills(
            state, first[0], first[1],
        ),
        ..Default::default()
    }
}

/// CR 733.2a + CR 118.3: a period the counting replay counted, offered as `parts` states, with
/// `pair` the frames its delta is read across and `records` the performances of the declaration it
/// publishes; a confirmation only once its first compared repetition is stated.
struct Counted {
    items: Vec<PeriodItem>,
    choices: Vec<PinnedDecision>,
    performance: Option<PeriodPerformance>,
    reach: PeriodReach,
    standing_depth: usize,
    departures: Vec<PredictedDeparture>,
    libraries: Vec<u32>,
    pair: Box<[GameState; 2]>,
    records: Vec<PerformedReach>,
    #[cfg(any(test, feature = "test-support"))]
    performed: Vec<String>,
    parts: BoundedOfferParts,
    judged: Option<Vec<FiredTrigger>>,
    /// The first repetition the kept walk answers otherwise than the counting replay's record.
    walked_until: Option<u32>,
    searched: Option<SearchedLibrary>,
}

impl Counted {
    /// The confirmation, its statement describing the repetitions before the earlier of the second
    /// and the walk's.
    fn stated(self, stated: StatedRepetition) -> Confirmation {
        let Counted {
            items,
            choices,
            performance,
            reach,
            standing_depth,
            departures,
            libraries,
            pair,
            records,
            #[cfg(any(test, feature = "test-support"))]
            performed,
            parts,
            judged,
            walked_until,
            searched,
        } = self;
        Confirmation {
            period: ConfirmedPeriod {
                items,
                reach,
                choices,
                standing_depth,
                counted_by: CountedBy::Replay(Box::new(Replayed {
                    departures,
                    libraries,
                })),
                performance,
                performed: records,
                recorded: None,
                outcomes: Outcomes::Refused,
                receipts: AnswerReceipts::default(),
                standing: StandingAnswers::default(),
                judged,
                // CR 733.2a: a counted statement describes its first repetition alone.
                stated_until: earlier(Some(2), walked_until),
                suggested: SuggestedCount::of(true),
                seats: BTreeSet::new(),
                searched,
            },
            delta: ResourceVector::period(&pair[0], &pair[1]),
            growth: ResourceVector::default(),
            frames: pair,
            departure: None,
            #[cfg(any(test, feature = "test-support"))]
            performed,
            bounded: Some(parts),
            multiplying: None,
            representable: None,
            stated,
        }
    }
}

/// CR 614.1a + CR 614.15 + CR 608.2c: the in-class comparisons read at `frames` — each functioning
/// one, and each of the abilities on the stack (CR 117.3b; a mana ability never waits there,
/// CR 605.3a) — once each.
fn in_class_reads<'a>(
    frames: impl Iterator<Item = &'a GameState>,
) -> Vec<crate::analysis::resource::FunctioningComparator> {
    use crate::game::ability_scan::{ComparatorRead, ConditionComparator};
    use crate::types::ability::QuantityExpr;
    let mut reads = Vec::new();
    for frame in frames {
        let stacked = frame.stack.iter().flat_map(|entry| {
            crate::analysis::repetition_delta::stack_entry_comparators(entry, frame)
        });
        for record in crate::analysis::resource::functioning_comparators(
            frame,
            crate::game::ability_scan::DefinitionPart::Whole,
        )
        .into_iter()
        .chain(stacked)
        {
            let in_class = matches!(
                &record.read,
                ComparatorRead::Stated(ConditionComparator {
                    lhs: QuantityExpr::Ref { qty },
                    rhs: QuantityExpr::Fixed { .. },
                    ..
                }) if in_class(qty)
            );
            if in_class && !reads.contains(&record) {
                reads.push(record);
            }
        }
    }
    reads
}

/// CR 614.1a + CR 614.15 + CR 733.2a: whether an in-class condition answers differently at some
/// aligned frame of the two replayed repetitions `first` and `second`.
fn crossing_explains(first: &[GameState], second: &[GameState]) -> bool {
    use crate::game::ability_scan::ComparatorRead;
    let reads = in_class_reads(first.iter().chain(second));
    first.iter().zip(second).any(|(a, b)| {
        reads.iter().any(|record| {
            let ComparatorRead::Stated(read) = &record.read else {
                return false;
            };
            matches!(
                (record.sides(a), record.sides(b)),
                (Some((al, ar)), Some((bl, br)))
                    if read.comparator.evaluate(al, ar) != read.comparator.evaluate(bl, br)
            )
        })
    })
}

/// Whether a repetition's writes step `qty` in closed form: a state count or a tally, not a value
/// fixed by the instance that produced it (CR 400.7) nor a count of distinct qualities (CR 201.2a,
/// CR 205.2a, CR 700.8).
fn in_class(qty: &crate::types::ability::QuantityRef) -> bool {
    use crate::types::ability::{HistoryWindow, QuantityRef as Q, TurnWindow};
    match qty {
        Q::HandSize { .. }
        | Q::LifeTotal { .. }
        | Q::GraveyardSize { .. }
        | Q::LifeAboveStarting
        | Q::ObjectCount { .. }
        | Q::PlayerCount { .. }
        | Q::CountersOn { .. }
        | Q::CountersOnObjects { .. }
        | Q::PlayerCounter { .. }
        | Q::SinglePlayerCounter { .. }
        | Q::Power { .. }
        | Q::BasePower { .. }
        | Q::Toughness { .. }
        | Q::Intensity { .. }
        | Q::ZoneCardCount { .. }
        | Q::TargetZoneCardCount { .. }
        | Q::CardsExiledBySource { .. }
        | Q::CrewHistoryCount { .. }
        | Q::DeployedBossCount
        | Q::Devotion { .. }
        | Q::UnspentMana { .. }
        | Q::Speed { .. }
        | Q::DungeonsCompleted => true,
        // CR 500.1 + CR 514.2 + CR 603.4: a `ThisTurn` tally steps with each repetition's writes;
        // a `LastTurn` snapshot is fixed at the prior turn's cleanup and cannot step within a turn.
        Q::LifeLost { window, .. }
        | Q::SpellsCast { window, .. }
        | Q::DamageDealtThisTurn { window, .. } => match window {
            TurnWindow::ThisTurn => true,
            TurnWindow::LastTurn => false,
        },
        // CR 702.29a: each cycling activation counts, this turn or this game.
        Q::CardsCycled { window, .. } => match window {
            HistoryWindow::ThisTurn | HistoryWindow::ThisGame => true,
        },
        // CR 701.54c + CR 701.54d: each tempt counts.
        Q::RingTemptCount
        | Q::LifeGained {
            basis: LifeGainBasis::ThisTurn(_),
        }
        | Q::EnteredThisTurn { .. }
        | Q::SacrificedThisTurn { .. }
        | Q::CrimesCommittedThisTurn
        | Q::EnergyPaidOrLostThisTurn
        | Q::VotesReceived { .. }
        | Q::CardsDrawnThisTurn { .. }
        | Q::OpponentSpellsCastSinceLastTurn { .. }
        | Q::BattlefieldEntriesThisTurn { .. }
        | Q::LandsPlayedThisTurn { .. }
        | Q::TurnsTaken
        | Q::ZoneChangeCountThisTurn { .. }
        | Q::ZoneChangeAggregateThisTurn { .. }
        | Q::AttackedThisTurn { .. }
        | Q::DescendedThisTurn
        | Q::LoyaltyAbilitiesActivatedThisTurn { .. }
        | Q::SpellsCastThisGame { .. }
        | Q::CounterAddedThisTurn { .. }
        | Q::CardsDiscardedThisTurn { .. }
        | Q::TokensCreatedThisTurn { .. }
        | Q::PlayerActionsThisTurn { .. }
        | Q::CommanderCastFromCommandZoneCount => true,
        Q::StartingLifeTotal { .. }
        | Q::StartingDeckSize { .. }
        | Q::TriggeringDiscoverValue
        | Q::TriggeringScryLookCount
        | Q::TriggeringScryBottomCount
        | Q::Variable { .. }
        | Q::ObjectManaValue { .. }
        | Q::TargetObjectManaValue { .. }
        | Q::ObjectColorCount { .. }
        | Q::ObjectNameWordCount { .. }
        | Q::NameStickerLetterCount { .. }
        | Q::ObjectTypelineComponentCount { .. }
        | Q::ManaSymbolsInManaCost { .. }
        | Q::SelfManaValue
        | Q::ExiledCardPower { .. }
        | Q::TrackedSetSize
        | Q::FilteredTrackedSetSize { .. }
        | Q::ExiledFromHandThisResolution
        | Q::PreviousEffectAmount { .. }
        | Q::InstructionResultAmount { .. }
        | Q::PreviousEffectCount
        | Q::EventContextAmount
        | Q::LifeGained {
            basis: LifeGainBasis::TriggeringEvent,
        }
        | Q::PreventionDamageAmount { .. }
        | Q::EventContextPlayerCount { .. }
        | Q::AttachmentsOnLeavingObject { .. }
        | Q::EventContextSourceCostX
        | Q::EventContextSourceModesChosen
        | Q::SpellsCastBeforeTriggeringSpell { .. }
        | Q::CardsDrawnLastTurn { .. }
        | Q::NotedNumber
        | Q::ChosenNumber
        | Q::PlayerChosenNumber { .. }
        | Q::CostXPaid
        | Q::KickerCount
        | Q::AdditionalCostPaymentCount
        | Q::AdditionalCostPaymentCountFor { .. }
        | Q::ConvokedCreatureCount
        | Q::TimesCostPaidThisResolution
        | Q::ManaSpentToCast { .. }
        | Q::ColorsInCommandersColorIdentity
        | Q::CommanderManaValue { .. }
        | Q::DieResultCount { .. }
        | Q::CoinFlipCount { .. }
        | Q::VoteCount { .. } => false,
        Q::ObjectCountDistinct { .. }
        | Q::ObjectCountBySharedQuality { .. }
        | Q::DistinctCardTypes { .. }
        | Q::SharedCardTypes { .. }
        | Q::DistinctSubtypes { .. }
        | Q::BasicLandTypeCount { .. }
        | Q::PartySize { .. }
        | Q::DistinctColorsAmong { .. }
        | Q::DistinctCounterKindsAmong { .. }
        | Q::BendTypesThisTurn
        | Q::PropertyAggregate(_)
        | Q::ControlledByEachPlayer { .. } => false,
    }
}

/// CR 733.2a: whether the cover certified the first of a verdict's two frame pairs; only a
/// fodder-growth verdict reports its pairs apart.
fn first_pair_certifies(verdict: &ObjectGrowthVerdict) -> bool {
    match verdict {
        ObjectGrowthVerdict::FodderGrowth([first, _]) => first.is_empty(),
        verdict => verdict.certifies(),
    }
}

/// CR 104.4b + CR 733.4: whether the mandatory span `span`, replayed twice from `frame`, recurs
/// for every living player, with net progress or none, and nothing moving toward a state-based
/// action: no loss axis (CR 704.5c), no driving resource falling on a carried permanent and no
/// marked damage growing (CR 704.5g, CR 704.5i, CR 704.5q), and no -1/-1 counter growth
/// (CR 704.5f). A player counter nothing in the loop reads is no way to stop it (CR 122.1), so
/// no unmeasured axis bars the period. A condition still to switch does not fail it either: that
/// is [`MandatoryReading::awaited_crossings`]' to say. A period that holds is returned as its take
/// performs it (CR 733.2a), keeping the outcomes its replay kept.
pub(crate) fn mandatory_period_holds(
    frame: &GameState,
    span: NamedSpan,
) -> Option<ConfirmedPeriod> {
    let _outcomes = OutcomesAdmitted::enter();
    #[cfg(feature = "test-support")]
    crate::game::perf_counters::record_play_trace(|counters| counters.mandatory_replays += 1);
    let Ok(
        period @ ReplayedPeriod {
            second: CycleEnd::CameRound,
            ..
        },
    ) = replay_period(frame, span, None, None)
    else {
        return None;
    };
    let floors = period.floors();
    let ReplayedPeriod {
        items,
        performance,
        end,
        choices,
        holder,
        s_n,
        s_n1,
        replay: s_n2,
        _probe,
        ..
    } = period;
    let living = seats(frame);
    let mut buried_growth = false;
    let covered = living.iter().all(|&seat| {
        let verdict = certify_object_growth_frames(
            [&s_n, &s_n1, &s_n2],
            |state| normalize_period_frame(state, &items, &Written::NONE),
            seat,
            Some(floors),
            None,
        );
        buried_growth |=
            verdict == ObjectGrowthVerdict::ResourceRecurrence(Some(RecurrenceCover::StackGrowth));
        verdict.certifies()
    });
    if !covered {
        return None;
    }
    let delta = period_delta(&s_n1, &s_n2);
    let (relieved, loss, _) = relieved_period_delta(&s_n1, &s_n2, delta.clone(), holder);
    // CR 104.4b + CR 405.5: entries the period buries are its unbounded axis.
    let buried_rises = buried_growth && floors[2] > floors[1];
    // CR 104.4b: a period that recurs exactly is a sequence of events with no way to stop.
    let holds = (period_recurs_without_end(&relieved, &loss, buried_rises)
        || delta.axis_components().is_empty())
        && living
            .iter()
            .all(|&seat| driving_resources_non_decreasing_carried(&s_n1, &s_n2, seat, Some(&s_n)))
        && delta
            .counters
            .get(&(CounterClass::Minus1Minus1, ObjectClass::Creature))
            .is_none_or(|&grew| grew <= 0);
    holds.then(|| ConfirmedPeriod {
        items,
        reach: span.reach,
        standing_depth: end.standing_depth,
        choices,
        counted_by: CountedBy::Threshold,
        performance,
        performed: Vec::new(),
        recorded: None,
        outcomes: Outcomes::Admitted,
        receipts: AnswerReceipts::default(),
        standing: StandingAnswers::of(frame),
        judged: certify_instructed_library_departure(&s_n1, &s_n2, [&s_n1, &s_n2], holder)
            .map(|certified| FiredTrigger::relieved(&certified, &s_n2)),
        stated_until: None,
        suggested: SuggestedCount::Reached,
        seats: seats(frame),
        searched: None,
    })
}

/// CR 104.4b + CR 603.4 + CR 603.8 + CR 611.3a + CR 614.1a: a condition whose margin, between two
/// replayed cycles, passes the point where its answer changes or moves toward it.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct AwaitedCrossing {
    condition: FunctioningComparator,
    /// What the condition answers past the crossing.
    answer: bool,
    /// The smallest and the largest distance to the crossing over the first cycle's frames.
    pub(crate) nearest: i64,
    pub(crate) farthest: i64,
}

impl AwaitedCrossing {
    /// The crossing `condition` awaits when its left side exceeds its right by `first` at a frame
    /// of one cycle and by `second` at the same frame of the next.
    pub(crate) fn between(
        condition: &FunctioningComparator,
        first: i64,
        second: i64,
    ) -> Option<Self> {
        let crate::game::ability_scan::ComparatorRead::Stated(read) = &condition.read else {
            return None;
        };
        let answer = awaited_answer(read.comparator, first, second)?;
        let distance = distance(read.comparator, answer, first);
        Some(Self {
            condition: condition.clone(),
            answer,
            nearest: distance,
            farthest: distance,
        })
    }

    /// Whether both await the same answer of the same condition. The source is left out, so a
    /// token a loop makes afresh each cycle is no new condition.
    pub(crate) fn same_crossing(&self, other: &Self) -> bool {
        self.answer == other.answer && self.condition.same_condition(&other.condition)
    }
}

/// What `comparator` answers at `margin`, its left side less its right.
fn answers(comparator: Comparator, margin: i64) -> bool {
    comparator.evaluate(margin.signum() as i32, 0)
}

/// The answer a comparison is on its way to when its margin moves from `first` to `second`: the
/// one it changed to, or the other one where it lies ahead. Every comparator's answer changes only
/// next to zero, so the margins -1, 0 and 1 show each answer there is.
fn awaited_answer(comparator: Comparator, first: i64, second: i64) -> Option<bool> {
    if first == second {
        return None;
    }
    let answer = answers(comparator, second);
    if answers(comparator, first) != answer {
        return Some(answer);
    }
    let ahead = |margin: i64| {
        if second > first {
            margin > second
        } else {
            margin < second
        }
    };
    (-1..=1)
        .any(|margin| ahead(margin) && answers(comparator, margin) != answer)
        .then_some(!answer)
}

/// How far `margin` is from the nearest margin at which `comparator` answers `answer`.
#[expect(clippy::disallowed_methods, reason = "loop distance")]
fn distance(comparator: Comparator, answer: bool, margin: i64) -> i64 {
    (-1..=1)
        .filter(|&at| answers(comparator, at) == answer)
        .map(|at| (margin - at).abs())
        .min()
        .expect("each comparator gives both answers next to zero")
}

/// Whether a condition the loop consults is still on its way to a crossing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Approach {
    /// It got nearer within the last cycle.
    Nearing,
    /// None is awaited, or none got nearer for a whole cycle.
    Stalled,
}

/// What a mandatory span's authoritative replay shows: its decision profile, the resources and
/// board one cycle moves, and the single player it drives every other living player's loss for.
pub(crate) struct MandatoryReading {
    pub(crate) profile: crate::types::game_state::LoopDecisionProfile,
    pub(crate) delta: ResourceVector,
    /// The delta the loss test reads: relieved of a certified instructed mill.
    pub(crate) loss: ResourceVector,
    /// The board one cycle moves; empty when the replay kept a random outcome (CR 705.1, CR 706.1)
    /// no certificate covers.
    pub(crate) residual: crate::analysis::resource::BoardDelta,
    pub(crate) winner: Option<PlayerId>,
    pub(crate) certificate: Option<OutcomeCertificate>,
    /// The count the span's offer names, read only for a period offered.
    pub(crate) offered: OfferedCount,
    /// How the second cycle ended.
    second: CycleEnd,
    /// The priority frames of the two cycles.
    frames: [Vec<GameState>; 2],
    /// How many triggered abilities the first cycle resolved.
    pub(crate) resolved: usize,
}

impl MandatoryReading {
    /// CR 104.4b + CR 603.4 + CR 603.8 + CR 611.3a + CR 614.1a: the crossings the conditions this
    /// loop consults are on their way to: each comparison read at the same frame of both cycles,
    /// on the same source or, where that is gone, on another with the same condition. Where the
    /// cycles differ in length only their first frames are known to match. A condition of a hidden
    /// card is left out, since a ruling it changed would show the card (CR 401.2, CR 402.3,
    /// CR 708.2).
    pub(crate) fn awaited_crossings(&self) -> Vec<AwaitedCrossing> {
        let _probe = SimulationProbeGuard::enter();
        let [first, second] = &self.frames;
        let aligned = if first.len() == second.len() {
            first.len()
        } else {
            1
        };
        let mut awaited: Vec<AwaitedCrossing> = Vec::new();
        for (before, after) in first.iter().zip(second).take(aligned) {
            let earlier = consulted_comparators(before);
            let later = consulted_comparators(after);
            for (read, other) in same_conditions(&earlier, &later) {
                let margin = |read: &FunctioningComparator, frame: &GameState| {
                    (read.sides(frame)).map(|(lhs, rhs)| i64::from(lhs) - i64::from(rhs))
                };
                let Some(crossing) = margin(read, before)
                    .zip(margin(other, after))
                    .and_then(|(from, to)| AwaitedCrossing::between(read, from, to))
                else {
                    continue;
                };
                match awaited
                    .iter_mut()
                    .find(|seen| seen.same_crossing(&crossing))
                {
                    Some(seen) => {
                        seen.nearest = seen.nearest.min(crossing.nearest);
                        seen.farthest = seen.farthest.max(crossing.farthest);
                    }
                    None => awaited.push(crossing),
                }
            }
        }
        awaited
    }

    /// CR 733.2a + CR 401.2: what an offer of this reading of `span` at `frame` publishes — one
    /// repetition's signature and objects, read on a replay of its holder's view with no random
    /// outcome admitted (CR 705.1, CR 706.1), and the first repetition the signature does not
    /// describe ([`ConfirmedPeriod`]'s `stated_until`); nothing where that replay refuses or ends
    /// otherwise.
    pub(crate) fn statement(
        &self,
        frame: &GameState,
        span: NamedSpan,
    ) -> (
        Option<crate::analysis::resource::PeriodSignature>,
        crate::analysis::resource::PeriodObjects,
        Option<u32>,
    ) {
        let read = || {
            let WaitingFor::Priority { player: holder } = frame.waiting_for else {
                return None;
            };
            let entries = play_trace::span_entries(frame, span)?;
            let PeriodRead { items, standing } = period_items(entries, span, frame);
            let _probe = SimulationProbeGuard::enter();
            let s0 = replay_base(frame, holder);
            let end = FrameEnd::of(
                &s0,
                holder,
                span.reach,
                period_standing(entries, span, frame),
            )
            .with_standing(standing);
            let mut replay = s0.clone();
            let (mut frames, mut events) = (Vec::new(), Vec::new());
            replay_cycle(
                &mut replay,
                &items,
                &end,
                &mut Vec::new(),
                Some(&mut frames),
                &mut events,
            )
            .ok()?;
            let s1 = replay.clone();
            let second = end.repeat(
                &mut replay,
                &items,
                &mut Vec::new(),
                None,
                &mut Vec::new(),
                None,
            );
            if second != self.second {
                return None;
            }
            let period = period_signature(
                &s0,
                [&s0, &s1],
                (second == CycleEnd::CameRound).then_some([&s1, &replay]),
                holder,
            );
            let came_round = second == CycleEnd::CameRound;
            let certified = came_round
                .then(|| {
                    crate::analysis::repetition_delta::certify(
                        [&s0, &s1, &replay],
                        |state| normalize_period_frame(state, &items, &Written::NONE),
                        holder,
                    )
                })
                .flatten();
            let until = stated_until(came_round, certified.as_ref(), &replay);
            let objects = crate::analysis::resource::PeriodObjects::published(
                &s0,
                &SourceScan::of(&frames, &events, 0..frames.len(), 0..events.len()).first(),
                &s0,
                &s1,
                holder,
            );
            Some((
                Some(crate::analysis::resource::PeriodSignature {
                    period,
                    scope: crate::analysis::resource::SignatureScope::Unbounded,
                }),
                objects,
                until,
            ))
        };
        read().unwrap_or_default()
    }
}

/// Each read of `earlier` with the first read of `later` that has its condition on the same source
/// or, where there is none, on any source; a read with neither is left out. The search past a
/// read's own source visits each distinct condition of `later` once, so a board of copies costs one
/// comparison for each copy.
fn same_conditions<'a>(
    earlier: &'a [FunctioningComparator],
    later: &'a [FunctioningComparator],
) -> impl Iterator<Item = (&'a FunctioningComparator, &'a FunctioningComparator)> {
    let mut by_source: HashMap<ObjectId, Vec<&FunctioningComparator>> = HashMap::new();
    for read in later {
        by_source.entry(read.source).or_default().push(read);
    }
    let distinct = LazyCell::new(move || {
        let mut distinct: Vec<&FunctioningComparator> = Vec::new();
        for read in later {
            if !distinct.iter().any(|seen| seen.same_condition(read)) {
                distinct.push(read);
            }
        }
        distinct
    });
    earlier.iter().filter_map(move |read| {
        by_source
            .get(&read.source)
            .and_then(|own| own.iter().find(|other| read.same_condition(other)))
            .or_else(|| distinct.iter().find(|other| read.same_condition(other)))
            .map(|other| (read, *other))
    })
}

/// CR 603.2b + CR 608.1 + CR 608.2c: the comparisons a loop inside one step consults at `frame`,
/// on sources every player may look at: each functioning one, and those of the ability on top of
/// the stack, the only one that resolves next.
fn consulted_comparators(frame: &GameState) -> Vec<FunctioningComparator> {
    use crate::types::zones::Zone;
    let top =
        frame.stack.back().into_iter().flat_map(|entry| {
            crate::analysis::repetition_delta::stack_entry_comparators(entry, frame)
        });
    crate::analysis::resource::in_step_comparators(frame)
        .into_iter()
        .chain(top)
        .filter(|read| {
            !frame.objects.get(&read.source).is_some_and(|source| {
                source.face_down || matches!(source.zone, Zone::Hand | Zone::Library)
            })
        })
        .collect()
}

/// The outcomes a mandatory reading kept that open a named choice, and whether the replay showed
/// what no one forced outcome reproduces.
pub(crate) struct OfferedCount {
    choices: Vec<DrawnResult>,
    unforceable: bool,
    /// Whether the two forecast cycles show a card the view blanked to a seat that was blind to it
    /// at the first cycle's start.
    pub(crate) reveals: bool,
}

impl OfferedCount {
    /// CR 104.4b + CR 608.2d: `WithoutEnd`, a draw, unless a condition is still on its way to a
    /// crossing that may end the loop, as `approach` says, or an outcome may open a choice that
    /// stops it; an optional action's prompt is never a proof point.
    ///
    /// The only site that can choose `WithoutEnd`: `offer_draw`, which it feeds, is the only
    /// caller of `build_shortcut_schema` or `build_shortcut_schema_within` whose count is not a
    /// fixed one.
    pub(crate) fn count(
        &self,
        frame: &GameState,
        span: NamedSpan,
        delta: &ResourceVector,
        approach: Approach,
    ) -> crate::analysis::decision_template::IterationCount {
        // CR 733.2a: a repetition that shows its holder a card it could not look at (CR 401.2,
        // CR 402.3, CR 406.3, CR 708.5) has no predictable result past that card.
        if self.reveals
            || approach == Approach::Nearing
            || an_outcome_may_stop(&self.choices, self.unforceable, |drawn| {
                forced_outcome_proof(frame, span, drawn)
            })
        {
            crate::analysis::decision_template::IterationCount::Fixed(
                crate::game::engine::repetition_budget(
                    frame,
                    delta,
                    &ResourceVector::default(),
                    None,
                ),
            )
        } else {
            crate::analysis::decision_template::IterationCount::WithoutEnd
        }
    }
}

/// Which board a mandatory reading replays its span from.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum ReadOn {
    /// The view keeping only what every seat may look at, outside a hand
    /// ([`shared_hidden_view`](crate::game::visibility::shared_hidden_view) over every seat).
    Game,
    /// The view of the holder of priority at the frame ([`replay_base`]).
    Holder,
}

/// The mandatory span `span` replayed for two cycles from `frame` on the board `on` names. On
/// `ReadOn::Game` it is the engine's reading, on that view, whose draw or win no player declares
/// (CR 104.4b, CR 104.2a, CR 733.4) and where an out in any player's hand that is legal only
/// mid-period is a way to stop the loop (CR 733.5); on `ReadOn::Holder` it is the holder's, the
/// reading an offer publishes (CR 733.2a, CR 401.2).
pub(crate) fn mandatory_reading(
    frame: &GameState,
    span: NamedSpan,
    on: ReadOn,
) -> Option<MandatoryReading> {
    use crate::types::game_state::{LoopDecision, LoopDecisionProfile, PriorityOut};
    let WaitingFor::Priority { player: holder } = frame.waiting_for else {
        return None;
    };
    let entries = play_trace::span_entries(frame, span)?;
    let PeriodRead { items, standing } = period_items(entries, span, frame);
    let standing_depth = period_standing(entries, span, frame);
    let viewers: Vec<PlayerId> = match on {
        ReadOn::Game => seats(frame).into_iter().collect(),
        ReadOn::Holder => vec![holder],
    };
    let (mut replay, blanked) = match on {
        ReadOn::Game => {
            let (view, blanked) = crate::game::visibility::shared_hidden_view(
                frame,
                &viewers,
                crate::game::visibility::KnownTo::EveryViewer,
            );
            (without_standing_passes(view), blanked)
        }
        ReadOn::Holder => {
            let replay = replay_base(frame, holder);
            let blanked = crate::game::visibility::hidden_from(&replay, holder);
            (replay, blanked)
        }
    };
    let out = PriorityOut::at(&replay);
    #[cfg(feature = "test-support")]
    crate::game::perf_counters::record_play_trace(|counters| counters.confirm_drives += 1);
    crate::game::perf_counters::record_period_confirm_replay();
    let _probe = SimulationProbeGuard::enter();
    let outcomes = OutcomesAdmitted::enter();
    outcomes.follow_writes();
    let end = FrameEnd::of(&replay, holder, span.reach, standing_depth).with_standing(standing);
    let hidden: Vec<BTreeSet<ObjectId>> = viewers
        .iter()
        .map(|viewer| &crate::game::visibility::hidden_from(&replay, *viewer) & &blanked)
        .collect();
    let mut lead = Vec::new();
    let resolved = replay_cycle(
        &mut replay,
        &items,
        &end,
        &mut Vec::new(),
        Some(&mut lead),
        &mut Vec::new(),
    )
    .ok()?
    .len();
    let s1 = replay.clone();
    let mut frames = Vec::new();
    let mut events = Vec::new();
    outcomes.second_cycle();
    let second = end.repeat(
        &mut replay,
        &items,
        &mut Vec::new(),
        Some(&mut frames),
        &mut events,
        None,
    );
    // CR 104.2a + CR 704.5c + CR 800.4a: a second cycle performed without coming round (its
    // holder won or left in it, or another seat left) is read as far as it went.
    if !second.performed() {
        return None;
    }
    let s2 = replay;
    let reveals = lead
        .iter()
        .chain([&s1])
        .chain(frames.iter())
        .chain([&s2])
        .any(|frame| {
            viewers.iter().zip(&hidden).any(|(viewer, hidden)| {
                !crate::game::visibility::shown(frame, *viewer, hidden).is_empty()
            })
        });
    let certificate = outcomes.certificate(&s2, &events);
    let mut profile = LoopDecisionProfile::of_window(
        [&s1.loop_decision_marks_with(out)],
        &s2.loop_decision_marks_with(out),
    );
    // CR 733.5: an out held at any frame, or a blanked card a seat may still act with.
    if !profile.members.contains(&LoopDecision::Optional)
        && ((on == ReadOn::Game
            && blanked_out(
                frame,
                &[&s1].into_iter().chain(frames.iter()).collect::<Vec<_>>(),
                &blanked,
            ))
            || frames
                .iter()
                .any(|frame| PriorityOut::at(frame) == PriorityOut::Held))
    {
        profile.members.insert(LoopDecision::Outs);
    }
    // CR 705.1 + CR 706.1: a replay that kept an outcome saw one outcome of many, so nothing it
    // read is forced or published, unless the certificate shows no outcome can stop the period.
    let kept = outcomes.kept() && certificate.is_none();
    if kept {
        profile.members.insert(LoopDecision::Random);
    } else if certificate.is_some() {
        profile.members.remove(&LoopDecision::Random);
    }
    let delta = period_delta(&s1, &s2);
    let (_, loss, _) = relieved_period_delta(&s1, &s2, delta.clone(), holder);
    let fallers: Vec<PlayerId> = seats(&s2)
        .into_iter()
        .filter(|seat| delta.life.get(seat).copied().unwrap_or(0) < 0)
        .collect();
    let read: Vec<&GameState> = frames.iter().collect();
    // CR 704.5a + CR 104.2a: the winner never dips, and two or more fallers cross lethal together.
    let winner = crate::analysis::loop_check::live_mandatory_loop_winner(&s1, &s2, &delta).filter(
        |&winner| {
            crate::analysis::loop_check::winner_life_never_dips(&read, winner)
                && (fallers.len() < 2
                    || crate::analysis::loop_check::fallers_lives_pairwise_equal(&read, &fallers))
        },
    );
    let residual = match &certificate {
        Some(certificate) => crate::analysis::resource::board_delta(
            &normalize_period_frame(&s1, &items, &certificate.written),
            &normalize_period_frame(&s2, &items, &certificate.written),
        ),
        None if kept => crate::analysis::resource::BoardDelta::default(),
        None => crate::analysis::resource::board_delta(&s1, &s2),
    };
    let (choices, unforceable) = if kept {
        outcomes.choices()
    } else {
        (Vec::new(), false)
    };
    Some(MandatoryReading {
        profile,
        residual,
        delta,
        loss,
        winner,
        certificate,
        offered: OfferedCount {
            choices,
            unforceable,
            reveals,
        },
        second,
        frames: [lead, frames],
        resolved,
    })
}

/// CR 733.5 + CR 401.2: whether a seat may act with a card the view blanked, read from the grant
/// layer of that card's zone, never the card (CR 702.143a + CR 702.143d, CR 406.3a).
fn blanked_out(start: &GameState, replayed: &[&GameState], blanked: &BTreeSet<ObjectId>) -> bool {
    use crate::types::zones::Zone;
    replayed.iter().any(|frame| {
        seats(frame).into_iter().any(|seat| {
            crate::game::casting::top_of_library_cast_grant_tops(frame, seat)
                .any(|top| blanked.contains(&top))
        })
    }) || blanked
        .iter()
        .filter_map(|id| start.objects.get(id))
        .any(|obj| match obj.zone {
            // Read in the replayed frames above: the top a grant names moves as the span mills.
            Zone::Library => false,
            // CR 708.7: a face-down permanent, which its controller may be allowed to turn face up.
            Zone::Battlefield => obj.face_down,
            Zone::Exile => {
                obj.face_down
                    && seats(start).into_iter().any(|seat| {
                        crate::game::casting::face_down_exile_cast_grant(start, obj, seat)
                    })
            }
            // A face-down command-zone card is a planar, scheme or boss deck card no player turns
            // face up, or a conspiracy the priority out clause already reads.
            // The view keeps hands, a graveyard is public, and spells normally can't be turned
            // face up (CR 708.7).
            Zone::Command | Zone::Hand | Zone::Graveyard | Zone::Stack => false,
        })
}

/// CR 104.4b + CR 608.2d: whether a recorded choice-opening outcome may stop the loop: one
/// whose every-option `proof` does not continue, or any when the replay showed what no one forced
/// outcome reproduces.
fn an_outcome_may_stop(
    choices: &[DrawnResult],
    unforceable: bool,
    mut proof: impl FnMut(DrawnResult) -> OptionProof,
) -> bool {
    !choices.is_empty()
        && (unforceable
            || choices
                .iter()
                .any(|&drawn| proof(drawn) != OptionProof::Continues))
}

/// CR 104.4b + CR 603.3b: the every-option proof of `span` from `frame` with every draw of
/// `drawn`'s kind showing it.
fn forced_outcome_proof(frame: &GameState, span: NamedSpan, drawn: DrawnResult) -> OptionProof {
    let _forced = ForcedDraw::enter(drawn);
    let _admitted = OutcomesAdmitted::enter();
    decision_points(frame, span, None)
}

/// Whether a replay admitted random outcomes, which keys an every-option proof's memo slot.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Outcomes {
    #[default]
    Refused,
    Admitted,
}

impl Outcomes {
    fn is_refused(&self) -> bool {
        *self == Outcomes::Refused
    }

    /// CR 705.1 + CR 706.1: whether the every-option proof of a period read as `profile` under
    /// `certificate` admits random outcomes.
    pub(crate) fn of(
        profile: &crate::types::game_state::LoopDecisionProfile,
        certificate: Option<&OutcomeCertificate>,
    ) -> Self {
        if certificate.is_some()
            || profile
                .members
                .contains(&crate::types::game_state::LoopDecision::Random)
        {
            Outcomes::Admitted
        } else {
            Outcomes::Refused
        }
    }
}

/// CR 603.3b + CR 733.2a: the every-option proof of the mandatory span `span` for the period read
/// as `profile`, read from the trace when kept. A random profile is never forced, so only its
/// proof, or one under `certificate`, may keep an outcome a replay draws.
pub(crate) fn span_option_proof(
    state: &GameState,
    span: NamedSpan,
    profile: &crate::types::game_state::LoopDecisionProfile,
    certificate: Option<&OutcomeCertificate>,
) -> (Outcomes, OptionProof) {
    let outcomes = Outcomes::of(profile, certificate);
    let proof = play_trace::order_proof(state, span.start, outcomes).unwrap_or_else(|| {
        let _admitted = (outcomes == Outcomes::Admitted).then(OutcomesAdmitted::enter);
        decision_points(state, span, certificate)
    });
    (outcomes, proof)
}

/// The resources a period from `before` to `after` moved, counting each object it mints under
/// its controller (CR 111.2).
pub(crate) fn period_delta(before: &GameState, after: &GameState) -> ResourceVector {
    let mut delta = ResourceVector::delta(
        &ResourceVector::snapshot(before),
        &ResourceVector::snapshot(after),
    );
    delta.add_minted_by_controller(after, minted_battlefield_ids(before, after));
    delta
}

/// CR 104.4b + CR 704.5a + CR 704.5b + CR 704.5c: a period recurs without end only with net
/// progress or buried entries in its relieved delta, and no loss axis in its loss delta.
pub(crate) fn period_recurs_without_end(
    relieved: &ResourceVector,
    loss: &ResourceVector,
    buried_rises: bool,
) -> bool {
    (relieved.is_net_progress() || buried_rises) && has_no_loss_axis(loss)
}

/// CR 603.3b: what the every-option proof found of a period's decision points.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OptionProof {
    /// Under every sequence of answers the loop comes round to a frame the closure covers.
    Continues,
    /// Under some sequence of answers the loop ends: the game ends or priority settles on an
    /// empty stack.
    Ends,
    /// Some sequence neither comes round nor ends within the budget.
    Undecided,
}

/// Why a closure edge or cover check has no frame: the loop ended, or the replay could not say.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Halt {
    Ends,
    Undecided,
}

/// CR 104.4b: a refused ordered replay ended the loop only when the game ended or priority
/// settled on an empty stack; any other refusal leaves the point a decision.
fn halt(replay: &GameState, refusal: &OfferRefusal) -> Halt {
    if replay.game_end.is_some()
        || (matches!(refusal, OfferRefusal::NoRecurrence) && replay.stack.is_empty())
    {
        Halt::Ends
    } else {
        Halt::Undecided
    }
}

/// The most closure edges the proof makes, an edge being one answer path replayed at one point;
/// with at most `1 + 2 * ONWARD_POINTS` replays per edge, the replays are linear in the budget.
const ORDER_EDGES: usize = 25;

/// The most runs the depth-first walk of the defender-order tree spends; when it cuts the walk short, the kept run finishes greedily.
const DEFENDER_RUNS: usize = 15;

/// The most eligible cards whose subsets a choice's decision domain is walked over.
const MAX_SUBSET_WALK: usize = 16;

/// The most ordering points a cover check replays, per onward frame, to come back to a node's
/// point; an edge costs at most `1 + 2 * ONWARD_POINTS` replays.
const ONWARD_POINTS: usize = 8;

/// The number of orders of `labels` labels, saturating rather than overflowing.
fn order_count(labels: usize) -> usize {
    (1..=labels)
        .try_fold(1usize, usize::checked_mul)
        .unwrap_or(usize::MAX)
}

/// Every order of the labels `labels`.
fn class_orders<T: Clone>(labels: &[T]) -> Vec<Vec<T>> {
    if labels.is_empty() {
        return vec![Vec::new()];
    }
    let mut out: Vec<Vec<T>> = Vec::new();
    for at in 0..labels.len() {
        let mut rest = labels.to_vec();
        let first = rest.remove(at);
        for mut tail in class_orders(&rest) {
            tail.insert(0, first.clone());
            out.push(tail);
        }
    }
    out
}

/// CR 603.3b + CR 104.4b: closes the frames reachable from `root` under every answer at every
/// decision point: each node is expanded once under each of its answers, and a successor no seen
/// node with its key covers becomes a node. Ends when an edge or a cover's replay ends the loop;
/// Undecided on a refusal or when the edges made and pending exceed `budget`.
fn frame_closure<N, K: PartialEq>(
    root: N,
    budget: usize,
    key: impl Fn(&N) -> K,
    orders: impl Fn(&N) -> usize,
    mut successor: impl FnMut(&N, usize) -> Result<N, Halt>,
    mut covers: impl FnMut(&N, &N) -> Result<bool, Halt>,
) -> OptionProof {
    let mut pending = orders(&root);
    if pending > budget {
        return OptionProof::Undecided;
    }
    let mut nodes = vec![root];
    let mut work = vec![0];
    let (mut edges, mut undecided) = (0usize, false);
    while let Some(at) = work.pop() {
        let mut reached = Vec::new();
        for order in 0..orders(&nodes[at]) {
            pending -= 1;
            edges += 1;
            match successor(&nodes[at], order) {
                Err(Halt::Ends) => return OptionProof::Ends,
                next => reached.push(next),
            }
        }
        for next in reached {
            let Ok(next) = next else {
                undecided = true;
                continue;
            };
            let mut covered = false;
            for seen in nodes.iter().filter(|seen| key(seen) == key(&next)) {
                match covers(seen, &next) {
                    Ok(true) => {
                        covered = true;
                        break;
                    }
                    Ok(false) => {}
                    Err(Halt::Ends) => return OptionProof::Ends,
                    Err(Halt::Undecided) => {
                        undecided = true;
                        covered = true;
                        break;
                    }
                }
            }
            if !covered {
                pending = pending.saturating_add(orders(&next));
                if edges.saturating_add(pending) > budget {
                    return OptionProof::Undecided;
                }
                nodes.push(next);
                work.push(nodes.len() - 1);
            }
        }
    }
    if undecided {
        OptionProof::Undecided
    } else {
        OptionProof::Continues
    }
}

/// The answer a road took at each prompt key; a later prompt with that key reuses it.
type Road = Vec<(PromptKey, PointAnswer)>;

/// A node of the proof: the priority frame before a decision point, the state at its prompt, the
/// point's key, and the road to it.
struct PointNode {
    frame: GameState,
    prompt: GameState,
    key: PromptKey,
    road: Road,
    /// What the outcomes of the replays that reached this node wrote.
    written: Written,
    /// The point's answer paths, found when the closure first counts them; `None` when they
    /// cannot all be listed.
    edges: std::cell::OnceCell<Option<Vec<Edge>>>,
    /// The frames before the next two points with this node's key, along `road`, and what the
    /// replays to the second wrote.
    onward: std::cell::OnceCell<Result<([GameState; 2], Written), Halt>>,
}

impl PointNode {
    fn edges(&self, find: impl FnOnce() -> Option<Vec<Edge>>) -> Option<&[Edge]> {
        self.edges.get_or_init(find).as_deref()
    }
}

/// One answer path at a node, with the node its replay reached when finding the path replayed it.
struct Edge {
    path: KeyedPath,
    reached: std::cell::RefCell<Option<Result<PointNode, Halt>>>,
}

fn point_key(labels: &[Label]) -> Vec<Label> {
    let mut key = labels.to_vec();
    key.sort();
    key
}

/// CR 603.3b + CR 104.4b: replays the span `span` from `frame` under every answer at every
/// decision point it meets, with saved orders asked rather than applied, closing over the frames
/// before each point; a frame is covered when the recorded road's certification, with each
/// frame's floor and, under `certificate`, what the outcomes wrote stripped, equates it with a
/// node at the same point.
pub(crate) fn decision_points(
    frame: &GameState,
    span: NamedSpan,
    certificate: Option<&OutcomeCertificate>,
) -> OptionProof {
    let WaitingFor::Priority { player: holder } = frame.waiting_for else {
        return OptionProof::Undecided;
    };
    let Some(entries) = play_trace::span_entries(frame, span) else {
        return OptionProof::Undecided;
    };
    let PeriodRead { items, standing } = period_items(entries, span, frame);
    let items: Vec<PeriodItem> = items
        .into_iter()
        .filter(|item| item.point.is_none())
        .collect();
    let _probe = SimulationProbeGuard::enter();
    let _bypass = crate::game::triggers::SavedOrdersBypass::enter();
    let s0 = replay_base(frame, holder);
    let end = FrameEnd::of(
        &s0,
        holder,
        span.reach,
        period_standing(entries, span, frame),
    )
    .with_standing(standing);
    let living = seats(frame);
    // The replay from `from` to the decision prompt it stops at: the frame before the prompt, the
    // state at it, the answers given on the way, and what its outcomes wrote.
    let replay_from = |from: &GameState, answering: Answering| {
        #[cfg(feature = "test-support")]
        crate::game::perf_counters::record_play_trace(|counters| counters.confirm_drives += 1);
        crate::game::perf_counters::record_period_confirm_replay();
        let own = OutcomesAdmitted::nested();
        let mut replay = from.clone();
        let mut stop = PointStop {
            answering,
            taken: Vec::new(),
            reached: None,
        };
        let out = replay_cycle_ordered(
            &mut replay,
            &items,
            &end,
            &mut Vec::new(),
            None,
            &mut Vec::new(),
            Some(&mut stop),
            None,
        );
        let written = own
            .as_ref()
            .map(OutcomesAdmitted::written)
            .unwrap_or_default();
        match (out, stop.reached) {
            (Ok(_), Some(frame)) => Ok((frame, replay, stop.taken, written)),
            (Ok(_), None) => Err(Halt::Undecided),
            (Err(refusal), _) => Err(halt(&replay, &refusal)),
        }
    };
    let road_with = |road: &Road, taken: &[(PromptKey, PointAnswer)]| {
        let mut road = road.clone();
        for (key, answer) in taken {
            road.retain(|(k, _)| k != key);
            road.push((key.clone(), answer.clone()));
        }
        road
    };
    let node_at = |frame: Option<GameState>, prompt: GameState, road: Road, written: Written| {
        // A prompt following another with no priority between is no node frame.
        let frame = frame.ok_or(Halt::Undecided)?;
        let (key, _) = decision_prompt(&prompt, ORDER_EDGES).ok_or(Halt::Undecided)?;
        Ok(PointNode {
            frame,
            prompt,
            key,
            road,
            written,
            edges: std::cell::OnceCell::new(),
            onward: std::cell::OnceCell::new(),
        })
    };
    let lineage = |node: &PointNode, mut written: Written| {
        written.extend(&node.written);
        written
    };
    let step = |node: &PointNode, path: &[(PromptKey, PointAnswer)]| {
        let (frame, prompt, taken, written) =
            replay_from(&node.frame, Answering::Path(path.iter().cloned().collect()))?;
        node_at(
            frame,
            prompt,
            road_with(&node.road, &taken),
            lineage(node, written),
        )
    };
    // CR 603.3b + CR 601.2c + CR 608.2d: `node`'s answer paths, found by replaying each answer at
    // its prompt and keeping that replay as the edge when priority comes before the next decision
    // prompt.
    let answer_edges = |node: &PointNode| {
        let (key, answers) = decision_prompt(&node.prompt, ORDER_EDGES)?;
        let mut edges = Vec::new();
        for answer in answers {
            let path = vec![(key.clone(), answer)];
            match replay_from(&node.frame, Answering::Path(path.iter().cloned().collect())) {
                Ok((None, prompt, _, _)) => {
                    let (_, tails) = decision_paths(&prompt, ORDER_EDGES)?;
                    edges.extend(tails.into_iter().map(|tail| Edge {
                        path: [path.as_slice(), &tail].concat(),
                        reached: std::cell::RefCell::new(None),
                    }));
                }
                reached => {
                    let reached = reached.and_then(|(frame, prompt, taken, written)| {
                        node_at(
                            frame,
                            prompt,
                            road_with(&node.road, &taken),
                            lineage(node, written),
                        )
                    });
                    edges.push(Edge {
                        path,
                        reached: std::cell::RefCell::new(Some(reached)),
                    });
                }
            }
            if edges.len() > ORDER_EDGES {
                return None;
            }
        }
        Some(edges)
    };
    // The node at the next point with `node`'s key, each point answered along the road.
    let onward = |node: &PointNode| -> Result<PointNode, Halt> {
        let mut held: Option<PointNode> = None;
        for _ in 0..ONWARD_POINTS {
            let at = held.as_ref().unwrap_or(node);
            let (frame, prompt, taken, written) =
                replay_from(&at.frame, Answering::Road(&at.road))?;
            let next = node_at(
                frame,
                prompt,
                road_with(&at.road, &taken),
                lineage(at, written),
            )?;
            if next.key == node.key {
                return Ok(next);
            }
            held = Some(next);
        }
        Err(Halt::Undecided)
    };
    let Ok(root) = replay_from(&s0, Answering::Path(Default::default()))
        .and_then(|(frame, prompt, _, written)| node_at(frame, prompt, Vec::new(), written))
    else {
        return OptionProof::Undecided;
    };
    frame_closure(
        root,
        ORDER_EDGES,
        |node| node.key.clone(),
        // A point whose paths cannot all be listed counts past the budget.
        |node| {
            node.edges(|| answer_edges(node))
                .map_or(ORDER_EDGES + 1, <[Edge]>::len)
        },
        |node, at| {
            let edge = node
                .edges(|| answer_edges(node))
                .and_then(|edges| edges.get(at))
                .ok_or(Halt::Undecided)?;
            let reached = edge.reached.take();
            reached.unwrap_or_else(|| step(node, &edge.path))
        },
        |seen, next| {
            let chain = next.onward.get_or_init(|| {
                let first = onward(next)?;
                let second = onward(&first)?;
                Ok(([first.frame, second.frame], second.written))
            });
            let ([y1, y2], onward_written) = chain.as_ref().map_err(|halt| *halt)?;
            let written = match certificate {
                Some(_) => lineage(seen, onward_written.clone()),
                None => Written::NONE,
            };
            let normalize = |state: &GameState| normalize_period_frame(state, &items, &written);
            let floors = period_floors([&seen.frame, &next.frame, y1], Some(y2), normalize);
            Ok(living.iter().all(|&seat| {
                certify_object_growth_frames(
                    [&seen.frame, &next.frame, y1],
                    normalize,
                    seat,
                    Some(floors),
                    None,
                )
                .certifies()
            }))
        },
    )
}

/// The players still in the game (CR 800.4a).
pub(crate) fn seats(state: &GameState) -> BTreeSet<PlayerId> {
    state
        .players
        .iter()
        .filter(|player| !player.is_eliminated)
        .map(|player| player.id)
        .collect()
}

/// CR 733.2a: the repetitions the reducer performed, with the seats that left the game in each.
pub(crate) struct Count {
    repetitions: u32,
    start: u32,
    pub(crate) departures: Vec<PredictedDeparture>,
    pub(crate) charge: Option<Charge>,
    /// The charged seat's library after each repetition from `start + 1`, while the
    /// count states every one.
    libraries: Vec<u32>,
}

/// What the charged seat's library holds after the repetitions a count advances by.
pub(crate) enum Library<'a> {
    /// The one repetition performed to this frame.
    After(&'a GameState),
    /// Repetitions applied or counted in closed form by this certified law.
    Law(&'a crate::analysis::repetition_delta::CertifiedDelta),
}

/// CR 401.2: the life the counted repetitions' hidden firings are assumed to cost `seat`:
/// `charged` so far, and the measured segment's rate, its second repetition's charge and the rise
/// per repetition after it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Charge {
    pub(crate) seat: PlayerId,
    pub(crate) charged: i64,
    pub(crate) rate: (i64, i64),
}

impl Charge {
    /// The charge of the `j`th repetition after the rate's measured one, floored at 0.
    pub(crate) fn at(&self, j: u32) -> i64 {
        let (second, rise) = self.rate;
        (second + i64::from(j) * rise).max(0)
    }

    /// Charges `k` repetitions at the rate, the last of them its new measured one.
    pub(crate) fn apply(&mut self, k: u32) {
        self.charged += (1..=k).map(|j| self.at(j)).sum::<i64>();
        self.rate.0 += i64::from(k) * self.rate.1;
    }
}

/// The ids every library on `state` holds.
pub(crate) fn library_ids(state: &GameState) -> Vec<ObjectId> {
    state
        .players
        .iter()
        .flat_map(|player| player.library.iter().copied())
        .collect()
}

/// CR 401.2: what the cards of `library` that `after` holds outside a library are assumed to cost
/// `seat` ([`crate::analysis::resource::identity_charge`]).
pub(crate) fn departure_charge(library: &[ObjectId], after: &GameState, seat: PlayerId) -> i64 {
    let moved = library.iter().copied().filter(|id| {
        after
            .objects
            .get(id)
            .is_some_and(|object| object.zone != crate::types::zones::Zone::Library)
    });
    crate::analysis::resource::identity_charge(
        &crate::analysis::resource::DepartureClass::of(after, moved),
        after,
        seat,
    )
}

impl Count {
    pub(crate) fn new(start: u32, charge: Option<Charge>) -> Self {
        Self {
            repetitions: start,
            start,
            departures: Vec::new(),
            charge,
            libraries: Vec::new(),
        }
    }

    pub(crate) fn repetitions(&self) -> u32 {
        self.repetitions
    }

    /// The seats that left in each counted repetition, and the library record.
    pub(crate) fn into_record(self) -> (Vec<PredictedDeparture>, Vec<u32>) {
        (self.departures, self.libraries)
    }

    /// Whether the record holds one entry per repetition counted since `start`; only then does it
    /// take more, so `libraries[i]` is always repetition `start + 1 + i`.
    fn records_every_repetition(&self) -> bool {
        self.libraries.len() == (self.repetitions - self.start) as usize
    }

    /// Counts `k` more repetitions, none of them performed.
    pub(crate) fn pass(&mut self, k: u32) {
        self.repetitions += k;
    }

    /// CR 733.2a: counts `k` more repetitions, recording the charged seat's library after each.
    pub(crate) fn advance(&mut self, k: u32, after: Library<'_>) {
        let recorded = self
            .charge
            .filter(|_| self.records_every_repetition())
            .map(|charge| charge.seat);
        self.repetitions += k;
        let Some(seat) = recorded else { return };
        match after {
            Library::After(state) => self
                .libraries
                .push(u32::try_from(state.library_of(seat).len()).unwrap_or(u32::MAX)),
            // A law that states no library rate ends the record.
            Library::Law(law) => {
                let (Some((first, rise)), Some(&before)) =
                    (law.library_rate(seat), self.libraries.last())
                else {
                    return;
                };
                let mut cards = i64::from(before);
                for j in 0..i64::from(k) {
                    cards += first + j * rise;
                    self.libraries
                        .push(u32::try_from(cards.max(0)).unwrap_or(u32::MAX));
                }
            }
        }
    }

    /// Counts `performance`, performed from this count's repetitions, with the entries its own
    /// count recorded.
    pub(crate) fn extend(&mut self, performance: crate::game::period_batch::Performance) {
        if self.records_every_repetition() {
            self.libraries.extend(performance.libraries);
        }
        self.repetitions += performance.repetitions;
        self.departures.extend(performance.departures);
    }

    /// Notes one replayed repetition from a frame holding `before` to `after` that ended as
    /// `ended`, its hidden firings charging `charge`: counted when it was performed; whether
    /// another may follow.
    pub(crate) fn note(
        &mut self,
        before: BTreeSet<PlayerId>,
        after: &GameState,
        ended: &CycleEnd,
        charge: i64,
    ) -> bool {
        if !ended.performed() {
            return false;
        }
        self.advance(1, Library::After(after));
        let mut left: BTreeSet<PlayerId> = before.difference(&seats(after)).copied().collect();
        // CR 704.5a + CR 733.2a: the seat whose life the assumed firings take to 0 leaves here.
        let charged_out = self.charge.as_mut().is_some_and(|counted| {
            counted.charged += charge;
            before.contains(&counted.seat)
                && after
                    .players
                    .iter()
                    .find(|player| player.id == counted.seat)
                    .is_some_and(|player| i64::from(player.life) - counted.charged <= 0)
                && left.insert(counted.seat)
        });
        self.departures
            .extend(PredictedDeparture::new(self.repetitions, left));
        *ended == CycleEnd::CameRound && !charged_out
    }

    /// The repetitions `holder` is still in the game after, by [`survived_repetitions`]'s rule.
    fn survived(&self, holder: PlayerId) -> u32 {
        survived_repetitions(self.repetitions, &self.departures, holder)
    }
}

/// CR 104.2a + CR 733.2a: how the last counted repetition, whose events are `last`, ends the game,
/// when it `ended` with `holder` the winner.
fn counted_ending(
    holder: PlayerId,
    state: &GameState,
    last: &[GameEvent],
    ended: &CycleEnd,
) -> Option<WinKind> {
    matches!(ended, CycleEnd::HolderWon(_)).then(|| recorded_win_kind(holder, state, last))
}

/// CR 104.2a + CR 733.2a: the win a performed repetition `holder` won names, read from the reasons
/// its `events` record for the holder's opponents (CR 102.3): one reason names its own win, several
/// or none name `ImmediateWin`.
fn recorded_win_kind(holder: PlayerId, state: &GameState, events: &[GameEvent]) -> WinKind {
    let reasons: BTreeSet<LossReason> = events
        .iter()
        .filter_map(|event| match event {
            GameEvent::PlayerLost { player_id, reasons }
                if crate::game::players::is_opponent(state, holder, *player_id) =>
            {
                Some(reasons)
            }
            _ => None,
        })
        .flatten()
        .copied()
        .collect();
    let mut reasons = reasons.into_iter();
    match (reasons.next(), reasons.next()) {
        (Some(reason), None) => WinKind::of_loss(reason),
        _ => WinKind::ImmediateWin,
    }
}

/// CR 733.2c: performs one cycle of `period` from `state`, a frame where `run`'s holder has
/// priority, ending where the cycle comes round again; the events it emits are appended to `events`. A
/// `declared` declaration answers the target prompts it pins at its repetition index.
pub(crate) fn perform_cycle(
    state: &mut GameState,
    period: &ConfirmedPeriod,
    run: &TakeRun,
    declared: Declared<'_>,
    events: &mut Vec<GameEvent>,
) -> CycleEnd {
    let (template, index) = declared.map_or((None, 0), |(template, index)| (Some(template), index));
    Repetition::of_period(period, run, template, Frame::Live).perform_one(state, index, events)
}

/// The frame a consumer performs repetitions on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Frame {
    /// The live state a take drives, re-seeded with its holder's priority before each repetition.
    Live,
    /// The holder's view a counting replay or a published or declared performance replays from.
    HolderView,
}

/// CR 733.2c: one repetition of a period as a consumer performs it, in its run and on its frame.
/// `charge` is the seat a counting replay charges hidden firings to, with what it has charged.
pub(crate) struct Repetition<'a> {
    pub(crate) run: &'a TakeRun,
    pub(crate) items: &'a [PeriodItem],
    pub(crate) outcomes: Outcomes,
    pub(crate) declared: Option<&'a DecisionTemplate>,
    pub(crate) frame: Frame,
    pub(crate) charge: Option<(PlayerId, i64)>,
    pub(crate) starts: crate::game::period_batch::Starts,
}

impl<'a> Repetition<'a> {
    pub(crate) fn of_period(
        period: &'a ConfirmedPeriod,
        run: &'a TakeRun,
        declared: Option<&'a DecisionTemplate>,
        frame: Frame,
    ) -> Self {
        Self {
            run,
            items: &period.items,
            outcomes: period.outcomes,
            declared,
            frame,
            charge: None,
            starts: crate::game::period_batch::Starts::Dropped,
        }
    }

    /// CR 733.2a: performs the repetition at 0-based `index` from `state`, its events appended to
    /// `events`; the declaration answers the prompts it pins at that index.
    pub(crate) fn perform_one(
        &self,
        state: &mut GameState,
        index: u32,
        events: &mut Vec<GameEvent>,
    ) -> CycleEnd {
        match self.frame {
            Frame::Live => crate::game::engine::reseed_take(state, self.run.0.holder),
            Frame::HolderView => {}
        }
        let _admitted = (self.outcomes == Outcomes::Admitted).then(OutcomesAdmitted::enter);
        // CR 733.2a: holder's-view runs are never judged; their frame is the reference's. A live
        // repetition is judged where the period's departures are certified or the take has a
        // statement.
        // A repetition performed to its holder's priority after its last reveal is not judged:
        // that stop may lie past the judge's divergence.
        let judged = (self.run.0.judged.is_some() || self.run.0.statement.is_some())
            && !matches!(*self.run.0.reveal.borrow(), Some(Reveal::StopAfter(_)));
        let judging = match (self.frame, judged) {
            (Frame::Live, true) => Judging::Against {
                reference: self.reference(state, index),
                index,
            },
            (Frame::Live, false) | (Frame::HolderView, _) => Judging::Off,
        };
        *self.run.0.judging.borrow_mut() = judging;
        self.run.0.repeat(
            state,
            self.items,
            &mut Vec::new(),
            None,
            events,
            self.declared.map(|template| (template, index)),
        )
    }

    /// CR 401.2 + CR 733.2a: the repetition at `index` as the confirmer performs it from where the
    /// take stands, on its holder's view of `state`, with the run's order memory and announced
    /// targets and with the outcome record and occurrence tally set aside.
    /// Beside the result, the life the cards it moved out of a library are assumed to cost the
    /// holder (CR 401.2).
    fn reference(
        &self,
        state: &GameState,
        index: u32,
    ) -> Result<(RepetitionResult, i64), ReferenceEnd> {
        let mut view = crate::game::visibility::proposer_hidden_view(state, self.run.0.holder);
        let library = library_ids(&view);
        let run = FrameEnd {
            judging: std::cell::RefCell::new(Judging::Reference(None)),
            reveal: Default::default(),
            ..self.run.0.clone()
        };
        let end = with_outcomes_set_aside(|| {
            crate::game::period_batch::with_tally_set_aside(|| {
                run.repeat(
                    &mut view,
                    self.items,
                    &mut Vec::new(),
                    None,
                    &mut Vec::new(),
                    self.declared.map(|template| (template, index)),
                )
            })
        });
        match (end, run.judging.into_inner()) {
            (end, Judging::Reference(Some(result))) if end.performed() => {
                Ok((result, departure_charge(&library, &view, self.run.0.holder)))
            }
            _ => Err(ReferenceEnd),
        }
    }

    /// CR 733.2a: the frame the repetition at 0-based `index` reaches from `state`, performed as
    /// [`Repetition::perform_one`] performs it and committed, on a copy and in a copy of the run;
    /// `None` when it does not come round.
    pub(crate) fn played(&self, state: &GameState, index: u32) -> Option<GameState> {
        let _take = crate::game::engine_casting::ConfirmedTakeGuard::enter();
        let mut played = state.clone();
        if self.frame == Frame::Live {
            crate::game::engine::reseed_take(&mut played, self.run.0.holder);
        }
        let journal_start = played.resolved_rules_journal.entries().len();
        let run = FrameEnd {
            judging: std::cell::RefCell::new(Judging::Off),
            reveal: Default::default(),
            ..self.run.0.clone()
        };
        let end = with_outcomes_set_aside(|| {
            crate::game::period_batch::with_tally_set_aside(|| {
                let _admitted = (self.outcomes == Outcomes::Admitted).then(OutcomesAdmitted::enter);
                run.repeat(
                    &mut played,
                    self.items,
                    &mut Vec::new(),
                    None,
                    &mut Vec::new(),
                    self.declared.map(|template| (template, index)),
                )
            })
        });
        // CR 733.1b: a committed repetition keeps only its journal's turn entries.
        crate::game::period_batch::commit_applied(&mut played, journal_start);
        (end == CycleEnd::CameRound).then_some(played)
    }

    /// The period's frame normalization, which the confirmer certifies its frames under.
    pub(crate) fn normalize(&self, state: &GameState) -> GameState {
        normalize_period_frame(state, self.items, &Written::NONE)
    }

    pub(crate) fn holder(&self) -> PlayerId {
        self.run.0.holder
    }

    pub(crate) fn reach(&self) -> PeriodReach {
        self.run.0.reach
    }

    /// CR 603.3b: how many trigger orders the run has applied so far.
    pub(crate) fn orders_applied(&self) -> usize {
        self.run.0.related.borrow().len()
    }
}

/// CR 733.2c: the run a take performs a period in, from the frame where its holder has priority.
pub(crate) struct TakeRun(FrameEnd);

impl TakeRun {
    /// Sets what the run's next repetitions do about the cards hidden from its holder, returning
    /// what it was.
    pub(crate) fn reveal(&self, reveal: Option<Reveal>) -> Option<Reveal> {
        std::mem::replace(&mut *self.0.reveal.borrow_mut(), reveal)
    }

    /// CR 603.3d + CR 733.2a: the run answers each target point the offer published as it stated,
    /// and its judged repetitions move what `statement` states through the period's
    /// `stated_until`, until `declared` answers a prompt otherwise than the period's record.
    pub(crate) fn of(
        state: &GameState,
        period: &ConfirmedPeriod,
        holder: PlayerId,
        statement: Option<&crate::analysis::resource::PeriodSignature>,
        declared: Option<&DecisionTemplate>,
    ) -> Self {
        let run = Self(FrameEnd {
            judged: period.judged.clone(),
            statement: statement.map(|signature| TakeStatement {
                signature: signature.clone(),
                until: period.stated_until,
            }),
            reanswered: statement
                .and(declared.zip(period.recorded_answers()))
                .map(|(declared, measured)| Reanswered::against(declared, measured)),
            ..FrameEnd::of(state, holder, period.reach, period.standing_depth)
        });
        run.0.announced.borrow_mut().extend(
            (period.choices.iter())
                .filter(|pin| {
                    matches!(pin, PinnedDecision::Targets { slot, .. }
                        if slot.point == ChoicePoint::AnnouncedTarget)
                })
                .cloned(),
        );
        run
    }

    /// The run `of` would be after applying `related`, the orders an earlier stretch of it applied,
    /// and re-answering first at `first_reanswer`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn resumed(
        state: &GameState,
        period: &ConfirmedPeriod,
        holder: PlayerId,
        statement: Option<&crate::analysis::resource::PeriodSignature>,
        declared: Option<&DecisionTemplate>,
        related: Vec<Vec<OrderKey>>,
        payments: Option<std::sync::Arc<Payments>>,
        first_reanswer: Option<u32>,
    ) -> Self {
        let run = Self::of(state, period, holder, statement, declared);
        *run.0.related.borrow_mut() = related;
        *run.0.payments.borrow_mut() = payments;
        if let Some(reanswered) = &run.0.reanswered {
            reanswered.first.set(first_reanswer);
        }
        run
    }

    /// CR 701.23h + CR 733.2a: the run with the dialogue's `picks` answering its searches.
    pub(crate) fn with_picks(self, picks: Vec<ObjectId>) -> Self {
        Self(FrameEnd { picks, ..self.0 })
    }

    /// The first 0-based repetition the run answered otherwise than the period's record.
    pub(crate) fn first_reanswer(&self) -> Option<u32> {
        self.0.first_reanswer()
    }

    /// CR 733.2a: the payments of the run's first repetition, which a run going on from a later
    /// one repeats.
    pub(crate) fn payments(&self) -> Option<std::sync::Arc<Payments>> {
        self.0.payments.borrow().clone()
    }

    pub(crate) fn into_related(self) -> Vec<Vec<OrderKey>> {
        self.0.related.into_inner()
    }

    /// CR 603.3b: the first `len` orders the run applied, its order memory where it had applied
    /// that many.
    pub(crate) fn related_prefix(&self, len: usize) -> Vec<Vec<OrderKey>> {
        self.0.related.borrow().iter().take(len).cloned().collect()
    }
}

/// CR 733.2b: whether a proposed sequence, or a shortened one, can still be performed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PeriodVerdict {
    Performs,
    /// No rotation of the period comes round from the frame, and no filler makes one come round.
    Cannot,
    Unproven,
}

/// The performability authority's reading of a frame.
#[derive(Debug, Clone)]
pub struct Performability {
    pub verdict: PeriodVerdict,
    /// The holder's-view replay state where each rotation that did not perform stopped; at such a
    /// stop the answer may have lost its target (CR 608.2b).
    pub stops: Vec<GameState>,
}

/// How many trials, each one run over every rotation, a defuse search may spend.
#[derive(Debug, Clone)]
pub struct DefuseBudget {
    trials: usize,
    spent: usize,
}

impl DefuseBudget {
    pub fn new(trials: usize) -> Self {
        Self { trials, spent: 0 }
    }

    pub fn spent(&self) -> usize {
        self.spent
    }

    pub(crate) fn spend(&mut self) -> bool {
        let left = self.spent < self.trials;
        self.spent += usize::from(left);
        left
    }
}

/// What a refused stop names: the play that could not be made, or the cost answer whose recorded
/// objects the prompt no longer offers.
#[derive(Debug, Clone)]
enum Role {
    Play {
        source: ObjectId,
        index: Option<usize>,
    },
    Cost {
        chosen: Vec<ObjectId>,
        offered: Vec<ObjectId>,
    },
}

impl Role {
    fn named(&self) -> &[ObjectId] {
        match self {
            Role::Play { source, .. } => std::slice::from_ref(source),
            Role::Cost { chosen, .. } => chosen,
        }
    }
}

/// One object of the period's record replaced by a filler, with its ability indexes mapped.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Substitution {
    from: ObjectId,
    to: ObjectId,
    indices: std::collections::BTreeMap<usize, usize>,
}

impl Substitution {
    fn apply(&self, items: &[PeriodItem], frame: &GameState) -> Vec<PeriodItem> {
        let map = |id: ObjectId| if id == self.from { self.to } else { id };
        (items.iter())
            .map(|item| {
                let mut item = item.clone();
                let moved = play_source(&item.action) == Some(self.from);
                item.action = match renamed(&item.action, map, frame) {
                    GameAction::ActivateAbility {
                        source_id,
                        ability_index,
                        payment_mode,
                    } if moved => GameAction::ActivateAbility {
                        source_id,
                        ability_index: *self.indices.get(&ability_index).unwrap_or(&ability_index),
                        payment_mode,
                    },
                    // A renamed cast casts the filler's own card.
                    GameAction::CastSpell {
                        object_id,
                        card_id,
                        targets,
                        payment_mode,
                    } if moved => GameAction::CastSpell {
                        object_id,
                        card_id: frame.objects.get(&object_id).map_or(card_id, |o| o.card_id),
                        targets,
                        payment_mode,
                    },
                    action => action,
                };
                item.trigger_source = item.trigger_source.map(map);
                item
            })
            .collect()
    }
}

/// The object a recorded play is made by: an activated ability's source or a cast card.
fn play_source(action: &GameAction) -> Option<ObjectId> {
    match action {
        GameAction::ActivateAbility { source_id, .. } => Some(*source_id),
        GameAction::CastSpell { object_id, .. } => Some(*object_id),
        _ => None,
    }
}

/// One trial's reading over every rotation.
struct Trial {
    verdict: PeriodVerdict,
    roles: Vec<Role>,
}

/// The defuse search's fixed inputs: the window the roles are read at and the frame it judges.
struct DefuseSearch<'a> {
    window: &'a GameState,
    frame: &'a GameState,
    period: &'a ConfirmedPeriod,
    holder: PlayerId,
}

/// CR 733.2a + CR 733.2b: whether `holder` can still perform `period` from `frame`, a priority
/// it holds after a responder shortened the sequence at `window`: each rotation of the period
/// replayed twice on the holder's view, with the plays a refusal lost filled by Engine B's fillers.
pub(crate) fn performability(
    window: &GameState,
    frame: &GameState,
    period: &ConfirmedPeriod,
    holder: PlayerId,
    budget: &mut DefuseBudget,
) -> Performability {
    // CR 117.3c + CR 117.3d: the frames are the holder's priorities; no other frame is read.
    if !matches!(frame.waiting_for, WaitingFor::Priority { player } if player == holder) {
        return Performability {
            verdict: PeriodVerdict::Unproven,
            stops: Vec::new(),
        };
    }
    let search = DefuseSearch {
        window,
        frame,
        period,
        holder,
    };
    let mut stops = Vec::new();
    // A query leaves the extremum reads of the game it judges as it found them.
    let verdict = crate::game::extremum::without_extremum_reads(|| {
        search.verdict(&period.items, &BTreeSet::new(), budget, Some(&mut stops))
    });
    Performability { verdict, stops }
}

impl DefuseSearch<'_> {
    /// The branch's verdict: its trial's, and where that is Cannot, its fillers'.
    fn verdict(
        &self,
        items: &[PeriodItem],
        stand_ins: &BTreeSet<ObjectId>,
        budget: &mut DefuseBudget,
        stops: Option<&mut Vec<GameState>>,
    ) -> PeriodVerdict {
        if !budget.spend() {
            return PeriodVerdict::Unproven;
        }
        let trial = self.perform_rotations(items, stops);
        if trial.verdict != PeriodVerdict::Cannot {
            return trial.verdict;
        }
        let roles: Vec<&Role> = (trial.roles.iter())
            .filter(|role| !role.named().iter().any(|id| stand_ins.contains(id)))
            .collect();
        // Where a lost play's role is empty, Engine B cannot name what would fill it, so its stop
        // is no defuse.
        if roles.iter().any(|role| self.blind_role(items, role)) {
            return PeriodVerdict::Unproven;
        }
        let mut tried = BTreeSet::new();
        let mut unproven = false;
        for role in roles {
            for sub in self.fillers(items, role, stand_ins) {
                if !tried.insert(sub.clone()) {
                    continue;
                }
                let mut next = stand_ins.clone();
                next.insert(sub.to);
                match self.verdict(&sub.apply(items, self.frame), &next, budget, None) {
                    PeriodVerdict::Performs => return PeriodVerdict::Performs,
                    PeriodVerdict::Cannot => {}
                    PeriodVerdict::Unproven => unproven = true,
                }
            }
        }
        if unproven {
            PeriodVerdict::Unproven
        } else {
            PeriodVerdict::Cannot
        }
    }

    /// One trial: each rotation of `items` starting at a play, replayed twice from the frame.
    fn perform_rotations(
        &self,
        items: &[PeriodItem],
        mut stops: Option<&mut Vec<GameState>>,
    ) -> Trial {
        let sources: BTreeSet<ObjectId> = (items.iter())
            .filter(|item| item.play.is_some())
            .filter_map(|item| play_source(&item.action))
            .collect();
        let mut verdicts = Vec::new();
        let mut roles = Vec::new();
        for start in (0..items.len()).filter(|&at| items[at].play.is_some()) {
            let mut rotated = items.to_vec();
            rotated.rotate_left(start);
            // CR 405.5: the plays are made above what stands on the frame's stack, which does not
            // resolve first.
            let floor = floor_of(&rotated);
            for item in &mut rotated {
                if let Some((depth, prompt)) = item.play {
                    item.play = Some((depth - floor + self.frame.stack.len(), prompt));
                }
            }
            let mut start_state = self.frame.clone();
            crate::game::priority::clear_pass_automation_for_probe(&mut start_state);
            let _probe = SimulationProbeGuard::enter();
            let mut replay =
                crate::game::visibility::proposer_hidden_view(&start_state, self.holder);
            let mut run = TakeRun::of(&replay, self.period, self.holder, None, None);
            run.0.answers = UnaskedAnswers::Lapse;
            run.0.standing_depth =
                (run.0.standing_depth + self.frame.stack.len()).saturating_sub(floor);
            let repetition = Repetition {
                run: &run,
                items: &rotated,
                outcomes: self.period.outcomes,
                declared: None,
                frame: Frame::HolderView,
                charge: None,
                starts: crate::game::period_batch::Starts::Dropped,
            };
            let ends = with_outcomes_set_aside(|| {
                crate::game::period_batch::with_tally_set_aside(|| {
                    let first = repetition.perform_one(&mut replay, 0, &mut Vec::new());
                    let second = (first == CycleEnd::CameRound)
                        .then(|| repetition.perform_one(&mut replay, 1, &mut Vec::new()));
                    (first, second)
                })
            });
            // CR 704.5a: a repetition that ends the game is performed.
            let performed = match &ends {
                (CycleEnd::CameRound, Some(second)) => second.performed(),
                (first, _) => first.performed() && *first != CycleEnd::CameRound,
            };
            let verdict = if performed {
                PeriodVerdict::Performs
            } else {
                let role = (run.0.stopped_at())
                    .and_then(|k| rotated.get(k))
                    .and_then(|item| self.refused_role(&run, &replay, item, &sources));
                if let Some(stops) = stops.as_deref_mut() {
                    stops.push(replay);
                }
                match role {
                    Some(role) => {
                        roles.push(role);
                        PeriodVerdict::Cannot
                    }
                    None => PeriodVerdict::Unproven,
                }
            };
            verdicts.push(verdict);
        }
        let verdict = if verdicts.contains(&PeriodVerdict::Performs) {
            PeriodVerdict::Performs
        } else if !verdicts.is_empty() && verdicts.iter().all(|v| *v == PeriodVerdict::Cannot) {
            PeriodVerdict::Cannot
        } else {
            PeriodVerdict::Unproven
        };
        Trial { verdict, roles }
    }

    /// The role a stop at `item` names when the stop is a refusal: a play due there that the
    /// reducer refuses, or a cost answer whose recorded play sources the prompt no longer offers;
    /// `None` for every other stop. An object `minted_before` reports minted is never named.
    fn refused_role(
        &self,
        run: &TakeRun,
        replay: &GameState,
        item: &PeriodItem,
        sources: &BTreeSet<ObjectId>,
    ) -> Option<Role> {
        if item.play.is_some() {
            let source = play_source(&item.action).filter(|id| !item.minted_before(*id, replay))?;
            let due = item.due(replay, &run.0);
            let refused = apply_for_seat_with_mode(
                &mut replay.clone(),
                item.seat,
                rebound(item, replay),
                PublicFinalizeMode::RulesOnly,
            )
            .is_err();
            let index = match &item.action {
                GameAction::ActivateAbility { ability_index, .. } => Some(*ability_index),
                _ => None,
            };
            return (due && refused).then_some(Role::Play { source, index });
        }
        item.cost_move.as_ref()?;
        let WaitingFor::PayCost {
            player, choices, ..
        } = &replay.waiting_for
        else {
            return None;
        };
        let GameAction::SelectCards { cards } = &item.action else {
            return None;
        };
        let gone = !cards.is_empty()
            && cards.iter().all(|id| {
                sources.contains(id) && !item.minted_before(*id, replay) && !choices.contains(id)
            });
        (*player == item.seat && gone).then(|| Role::Cost {
            chosen: cards.clone(),
            offered: choices.clone(),
        })
    }

    /// The ability indexes `source` plays at in `items`.
    fn play_indices(items: &[PeriodItem], source: ObjectId) -> BTreeSet<usize> {
        (items.iter())
            .filter(|item| item.play.is_some())
            .filter_map(|item| match &item.action {
                GameAction::ActivateAbility {
                    source_id,
                    ability_index,
                    ..
                } if *source_id == source => Some(*ability_index),
                _ => None,
            })
            .collect()
    }

    fn role_of(
        &self,
        play: (ObjectId, usize),
    ) -> BTreeSet<crate::analysis::ability_graph::AxisKey> {
        crate::analysis::ability_graph::filler_role(self.window, self.holder, play)
    }

    /// Whether the search is blind at `role`: a lost play Engine B puts in no cycle, a cast (no
    /// Engine B node), or a cost answer whose chosen object plays at an index in no cycle.
    fn blind_role(&self, items: &[PeriodItem], role: &Role) -> bool {
        match role {
            Role::Play {
                source,
                index: Some(index),
            } => self.role_of((*source, *index)).is_empty(),
            Role::Play { index: None, .. } => true,
            Role::Cost { chosen, .. } => chosen.iter().any(|x| {
                (Self::play_indices(items, *x).into_iter())
                    .any(|index| self.role_of((*x, index)).is_empty())
            }),
        }
    }

    /// The holder's objects that could fill `role` at the frame, read only in public zones
    /// (CR 400.2), stand-ins excluded.
    fn fillers(
        &self,
        items: &[PeriodItem],
        role: &Role,
        stand_ins: &BTreeSet<ObjectId>,
    ) -> Vec<Substitution> {
        let candidates = |source: ObjectId, index: usize| {
            let role = self.role_of((source, index));
            crate::analysis::ability_graph::filler_candidates(self.frame, self.holder, &role)
                .into_iter()
                .filter(move |(id, _)| *id != source && !stand_ins.contains(id))
        };
        match role {
            Role::Play { index: None, .. } => Vec::new(),
            Role::Play {
                source,
                index: Some(index),
            } => {
                let name = self.window.objects.get(source).map(|o| &o.name);
                let mut fillers: Vec<(ObjectId, usize)> = candidates(*source, *index).collect();
                // A twin of the lost play's source at the same ability is tried first.
                fillers.sort_by_key(|(id, j)| {
                    !(j == index && self.frame.objects.get(id).map(|o| &o.name) == name)
                });
                (fillers.into_iter())
                    .map(|(to, j)| Substitution {
                        from: *source,
                        to,
                        indices: [(*index, j)].into(),
                    })
                    .collect()
            }
            Role::Cost { chosen, offered } => {
                let mut fillers = Vec::new();
                for x in chosen {
                    let indices = Self::play_indices(items, *x);
                    for y in offered.iter().filter(|y| *y != x && !stand_ins.contains(y)) {
                        let mapped: Option<std::collections::BTreeMap<usize, usize>> = (indices
                            .iter())
                        .map(|i| {
                            candidates(*x, *i)
                                .find(|(id, _)| id == y)
                                .map(|(_, j)| (*i, j))
                        })
                        .collect();
                        if let Some(indices) = mapped {
                            fillers.push(Substitution {
                                from: *x,
                                to: *y,
                                indices,
                            });
                        }
                    }
                }
                fillers
            }
        }
    }
}

/// CR 733.2a: performs `declared` (the recorded answers when `None`) forward from `start`, a frame
/// where `holder` has priority, to `until` with its hidden firings charged to `charge` (CR 401.2),
/// and states how far it reached, returning beside that record the replay it ended on, how its
/// last repetition ended and the repetitions it counted. A performance ends at the first
/// repetition that does not come round, so at a `Departed` or `Refused` ending the replay is where
/// that repetition stopped. It performs from `start`, or from `from`, where an earlier performance
/// answering alike stood; `until` bounds what is performed from where it starts. Only under
/// `Starts::KeepLast` does it return where its last attempted repetition started.
#[allow(clippy::too_many_arguments)]
fn perform_declared_to(
    start: &GameState,
    from: Option<&ResumePoint>,
    items: &[PeriodItem],
    reach: PeriodReach,
    standing_depth: usize,
    holder: PlayerId,
    declared: Option<&DecisionTemplate>,
    until: crate::game::period_batch::Until,
    charge: Option<PlayerId>,
    starts: crate::game::period_batch::Starts,
    measured: Option<&[PinnedDecision]>,
) -> DeclaredRun {
    let _probe = SimulationProbeGuard::enter();
    let run = TakeRun(FrameEnd {
        reanswered: measured
            .zip(declared)
            .map(|(measured, declared)| Reanswered::against(declared, measured)),
        ..FrameEnd::of(start, holder, reach, standing_depth)
    });
    let (mut replay, at, mut departures, mut libraries, charged) = match from {
        Some(from) => {
            *run.0.related.borrow_mut() = from.related.clone();
            *run.0.payments.borrow_mut() = from.payments.clone();
            (
                from.start.state.clone(),
                from.start.index,
                from.departures.clone(),
                from.libraries.clone(),
                from.start.charged.unwrap_or(0),
            )
        }
        None => (start.clone(), 0, Vec::new(), Vec::new(), 0),
    };
    let prior = departures.len();
    let repetition = Repetition {
        run: &run,
        items,
        outcomes: Outcomes::Refused,
        declared,
        frame: Frame::HolderView,
        charge: charge.map(|seat| (seat, charged)),
        starts,
    };
    let performed = crate::game::period_batch::perform(&mut replay, &repetition, at, until, None);
    departures.extend(performed.departures);
    if libraries.len() == at as usize {
        libraries.extend(performed.libraries);
    }
    let repetitions = at + performed.repetitions;
    let ending = matches!(performed.last, CycleEnd::HolderWon(_)).then(|| {
        (
            recorded_win_kind(holder, start, &performed.last_events),
            holder,
        )
    });
    let from = performed.started.map(|s| ResumePoint {
        related: run.related_prefix(s.orders),
        payments: run.payments(),
        departures: departures[..prior + s.departed].to_vec(),
        libraries: libraries.iter().take(s.index as usize).copied().collect(),
        start: s,
    });
    let record = PerformedReach {
        decisions: declared.map_or_else(Vec::new, |template| template.decisions.clone()),
        reach: survived_repetitions(repetitions, &departures, holder),
        ending,
        departures,
    };
    DeclaredRun {
        reanswered: run.first_reanswer(),
        payments: run.payments(),
        record,
        frame: replay,
        last: performed.last,
        repetitions,
        survival: performed.survival,
        from,
        libraries,
    }
}

/// CR 733.2a: whether two declarations give every repetition before `below` the same answers; a
/// scheduled target is read only at a repetition's index, every other pin at every repetition.
fn answer_alike(a: Option<&[PinnedDecision]>, b: Option<&[PinnedDecision]>, below: u32) -> bool {
    let target_alike = |p: &TargetPin, q: &TargetPin| match (p, q) {
        (TargetPin::Scheduled(p), TargetPin::Scheduled(q)) => {
            (0..below).all(|i| p.ranking_at(i) == q.ranking_at(i))
        }
        _ => p == q,
    };
    let pin_alike = |x: &PinnedDecision, y: &PinnedDecision| match (x, y) {
        (
            PinnedDecision::Targets {
                slot: sx,
                targets: tx,
            },
            PinnedDecision::Targets {
                slot: sy,
                targets: ty,
            },
        ) => sx == sy && tx.len() == ty.len() && tx.iter().zip(ty).all(|(p, q)| target_alike(p, q)),
        _ => x == y,
    };
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => a.len() == b.len() && a.iter().zip(b).all(|(x, y)| pin_alike(x, y)),
        (None, Some(_)) | (Some(_), None) => false,
    }
}

/// Leaves `remaining` repetitions of the open offer's declare budget at `state`'s revision.
#[cfg(any(test, feature = "test-support"))]
pub fn leave_declare_budget_for_tests(state: &mut GameState, remaining: u32) {
    let revision = state.state_revision;
    state.edit_waiting_for(|prompt| {
        crate::game::engine::answer_receipts(prompt)
            .expect("an open loop-shortcut offer")
            .at_mut(revision)
            .declared_spent = crate::game::engine::MAX_SHORTCUT_CYCLES.saturating_sub(remaining);
    });
}

/// CR 733.2a: where a take that performed `delivered` repetitions of `period` from `start` to `end`
/// must stop for `holder` ([`FrameEnd::survived`]), `last` being where its last repetition started;
/// `None` where it may stand, as it does where they do no better with none.
pub(crate) fn take_stops_at(
    [start, end]: [&GameState; 2],
    last: Option<&crate::game::period_batch::RepetitionStart>,
    period: &ConfirmedPeriod,
    run: &TakeRun,
    declared: Option<&DecisionTemplate>,
    delivered: u32,
) -> Option<u32> {
    let holder = run.0.holder;
    let _probe = SimulationProbeGuard::enter();
    let _work = CheckedWork::enter(u64::MAX);
    let view = |state: &GameState| {
        let mut view = replay_base(state, holder);
        crate::game::engine::reseed_take(&mut view, holder);
        view
    };
    let [from, on] = [start, end].map(view);
    let last = last.map(|last| (last.index, view(&last.state)));
    let end = FrameEnd {
        payments: run.0.payments.clone(),
        ..FrameEnd::of(&from, holder, period.reach, period.standing_depth)
    };
    let (items, unasked) = (&period.items, Survival::default());
    let held = [
        last.as_ref().map(|(at, board)| (*at, board)),
        Some((delivered, &on)),
    ];
    let count = end.survived(&from, items, declared, delivered, held, &unasked)?;
    let stops = count < delivered && (count > 0 || end.outlook(&from, items) != Outlook::Dies);
    stops.then_some(count)
}

/// [`perform_declared_to`] of `period` from `state`'s view for `holder`, as its offer frame was,
/// for at most `n` repetitions.
pub(crate) fn perform_declared_on(
    state: &GameState,
    period: &ConfirmedPeriod,
    holder: PlayerId,
    declared: &DecisionTemplate,
    n: u32,
) -> PerformedReach {
    let mut start = replay_base(state, holder);
    period.standing.answer_frame(&mut start);
    start.waiting_for = WaitingFor::Priority { player: holder };
    // CR 401.2: a counted period's declarations are performed under the counting replay's charge.
    perform_declared_to(
        &start,
        None,
        &period.items,
        period.reach,
        period.standing_depth,
        holder,
        Some(declared),
        crate::game::period_batch::Until::PastDepartures(n),
        (!period.counted_by.is_threshold()).then_some(holder),
        crate::game::period_batch::Starts::Dropped,
        None,
    )
    .record
}

/// CR 119.3 + CR 601.2c + CR 800.4a: per slot that took life at an opponent, the life one
/// resolution takes at its recorded aim and at each reachable living opponent, replayed from the
/// offer frame with the slot declared there, and again with each set of opponents that leaves one
/// in the game eliminated first, and how many repetitions each offer-frame zero lasts. Beside them,
/// the [`replacement_orders`] at the first order prompt a probe could not answer.
fn measure_seat_takes(
    frame: &GameState,
    holder: PlayerId,
    s_n: &GameState,
    items: &[PeriodItem],
    end: &FrameEnd,
    frames: &[GameState],
    choices: &[PinnedDecision],
) -> (
    crate::analysis::resource::MeasuredTakes,
    Vec<Vec<PinnedDecision>>,
) {
    use crate::analysis::decision_template::{
        DecisionGroupKey, DecisionKind, IterationCount, ReplayMode,
    };
    let charges = |frames: &[GameState]| {
        let refs: Vec<&GameState> = frames.iter().collect();
        let (&last, window) = refs.split_last()?;
        let touch = crate::analysis::resource::certified_period_touch(window, last);
        Some(
            crate::game::engine::bounded_cycle_charged_targets_for_window(&touch, holder, i64::MAX),
        )
    };
    let Some(recorded) = charges(frames) else {
        return ((Vec::new(), Vec::new()), Vec::new());
    };
    let record: Vec<(DecisionSlot, PlayerId, i64)> = recorded
        .iter()
        .filter_map(|charge| {
            let aim = charge.aimed_at.filter(|seat| *seat != holder)?;
            Some((charge.slot.clone(), aim, charge.magnitude))
        })
        .collect();
    let declared_at = |seat: PlayerId, slots: &[&DecisionSlot], count: u32| DecisionTemplate {
        owner: holder,
        decisions: choices
            .iter()
            .cloned()
            .map(|decision| match decision {
                PinnedDecision::Targets { slot, .. } if slots.contains(&&slot) => {
                    PinnedDecision::Targets {
                        slot,
                        targets: vec![TargetPin::Scheduled(TargetSchedule::Constant(
                            Ranking::one(AnnouncementSubject::Seat(seat)),
                        ))],
                    }
                }
                other => other,
            })
            .collect(),
        replay: ReplayMode::Scheduled {
            count: IterationCount::Fixed(count),
        },
        key: DecisionGroupKey::from_sources(&[], DecisionKind::LoopChoice),
    };
    let mut takes: Vec<(BTreeSet<PlayerId>, DecisionSlot, PlayerId, i64)> = record
        .iter()
        .map(|(slot, aim, took)| (BTreeSet::new(), slot.clone(), *aim, *took))
        .collect();
    let opponents: Vec<PlayerId> = frame
        .players
        .iter()
        .filter(|p| !p.is_eliminated && p.id != holder)
        .map(|p| p.id)
        .collect();
    // ponytail: one replay per departed set and remaining seat, and the departed sets grow
    // exponentially with seat count; measure only the chain of departures the witness predicts
    // if that cost shows.
    let departed_sets = (0u32..(1 << opponents.len()) - 1).map(|mask| {
        opponents
            .iter()
            .enumerate()
            .filter(|(bit, _)| mask & (1 << bit) != 0)
            .map(|(_, seat)| *seat)
            .collect::<BTreeSet<PlayerId>>()
    });
    let mut orders = Vec::new();
    for gone in departed_sets {
        let mut start = s_n.clone();
        for seat in &gone {
            crate::game::elimination::eliminate_player(
                &mut start,
                *seat,
                LossReason::LifeTotal,
                &mut Vec::new(),
            );
        }
        for seat in opponents
            .iter()
            .copied()
            .filter(|seat| !gone.contains(seat))
        {
            let probes: Vec<&(DecisionSlot, PlayerId, i64)> = record
                .iter()
                .filter(|(slot, aim, _)| {
                    (!gone.is_empty() || *aim != seat)
                        && recorded
                            .iter()
                            .any(|charge| charge.slot == *slot && charge.reaches.contains(&seat))
                })
                .collect();
            if probes.is_empty() {
                continue;
            }
            let probed: Vec<&DecisionSlot> = probes.iter().map(|(slot, ..)| slot).collect();
            let template = declared_at(seat, &probed, 2);
            let mut replay = start.clone();
            let mut measured = Vec::new();
            let came_round = end.repeat(
                &mut replay,
                items,
                &mut Vec::new(),
                None,
                &mut Vec::new(),
                Some((&template, 0)),
            ) == CycleEnd::CameRound
                && end.repeat(
                    &mut replay,
                    items,
                    &mut Vec::new(),
                    Some(&mut measured),
                    &mut Vec::new(),
                    Some((&template, 1)),
                ) == CycleEnd::CameRound;
            let Some(at) = charges(&measured).filter(|_| came_round) else {
                if orders.is_empty() {
                    orders = replacement_orders(&replay);
                }
                continue;
            };
            takes.extend(at.into_iter().filter_map(|charge| {
                (charge.aimed_at == Some(seat)
                    && probes.iter().any(|(probe, ..)| *probe == charge.slot))
                .then_some((gone.clone(), charge.slot, seat, charge.magnitude))
            }));
        }
    }
    // CR 704.5g + CR 733.2a: a zero measured at a seat lasts as many repetitions as the period
    // still comes round with every slot measured there declared there, where it stops with no
    // seat having left; one that outlasts a seat is read as lasting.
    let cap = crate::analysis::resource::cascade_horizon(frame);
    let zero_seats: BTreeSet<PlayerId> = takes
        .iter()
        .filter(|(gone, .., took)| gone.is_empty() && *took == 0)
        .map(|(_, _, seat, _)| *seat)
        .collect();
    let mut lifetimes = Vec::new();
    for seat in zero_seats {
        let slots: Vec<&DecisionSlot> = takes
            .iter()
            .filter(|(gone, _, at, _)| gone.is_empty() && *at == seat)
            .map(|(_, slot, ..)| slot)
            .collect();
        let template = declared_at(seat, &slots, cap);
        let mut replay = s_n.clone();
        let mut came = 0u32;
        while came < cap
            && end.repeat(
                &mut replay,
                items,
                &mut Vec::new(),
                None,
                &mut Vec::new(),
                Some((&template, came)),
            ) == CycleEnd::CameRound
        {
            came += 1;
        }
        let left = replay
            .players
            .iter()
            .any(|p| p.is_eliminated && opponents.contains(&p.id));
        if came < cap && !left {
            lifetimes.push((seat, came));
        }
    }
    ((takes, lifetimes), orders)
}

/// CR 508.1b + CR 800.4a: where a performance stopped at a declare-attackers prompt because a
/// recorded attacker's defender is no longer one it may attack, or at a trigger's target prompt
/// because the seat its declaration names there has left the game.
#[derive(Debug, Clone)]
pub(crate) struct DefenderStop {
    /// The 0-based index of the repetition the performance ended in.
    index: u32,
    /// Each stopped slot, with the schedule its performance declared there (an attacker's record
    /// from index 0 when it declared none).
    slots: Vec<(DecisionSlot, Vec<(u32, Ranking)>)>,
    /// The subjects the walk tries at every stopped slot, in `get_valid_attack_targets` order.
    candidates: Vec<AnnouncementSubject>,
}

/// CR 733.2a: where a declared performance stood before its last attempted repetition, from which
/// a declaration answering every earlier repetition alike performs the rest.
struct ResumePoint {
    start: crate::game::period_batch::RepetitionStart,
    /// CR 603.3b: the run's order memory when that repetition began.
    related: Vec<Vec<OrderKey>>,
    payments: Option<std::sync::Arc<Payments>>,
    /// CR 800.4a: the departures counted before that repetition.
    departures: Vec<PredictedDeparture>,
    /// The charged seat's library after each repetition before that one.
    libraries: Vec<u32>,
}

/// A declared performance: its record, the replay it ended on, how its last repetition ended, the
/// repetitions it counted from the frame, and where its last attempted repetition started.
struct DeclaredRun {
    survival: Survival,
    payments: Option<std::sync::Arc<Payments>>,
    /// The first 0-based repetition answered otherwise than the record it was measured against.
    reanswered: Option<u32>,
    record: PerformedReach,
    frame: GameState,
    last: CycleEnd,
    repetitions: u32,
    from: Option<ResumePoint>,
    libraries: Vec<u32>,
}

/// The slot and schedule `declared` pins at `point` for the prompt `prompted` names at `frame`.
fn declared_schedule<'a>(
    declared: Option<&'a DecisionTemplate>,
    frame: &GameState,
    point: ChoicePoint,
    prompted: ObjectId,
) -> Option<(&'a DecisionSlot, &'a TargetSchedule)> {
    declared?.decisions.iter().find_map(|pin| match pin {
        PinnedDecision::Targets { slot, targets }
            if slot.point == point
                && crate::game::engine::slot_source_prompted(frame, &slot.source, prompted) =>
        {
            match targets.as_slice() {
                [TargetPin::Scheduled(schedule)] => Some((slot, schedule)),
                _ => None,
            }
        }
        _ => None,
    })
}

/// `schedule` as the segments a defender walk extends; `None` for a round robin.
fn segments(schedule: &TargetSchedule) -> Option<Vec<(u32, Ranking)>> {
    match schedule {
        TargetSchedule::Constant(ranking) => Some(vec![(0, ranking.clone())]),
        TargetSchedule::Piecewise(schedule) => Some(schedule.clone()),
        TargetSchedule::RoundRobin(_) => None,
    }
}

/// CR 508.1b: the announcement subject naming the defender `target` at `state`.
fn defender_subject(
    target: crate::game::combat::AttackTarget,
    state: &GameState,
) -> Option<AnnouncementSubject> {
    use crate::game::combat::AttackTarget;
    match target {
        AttackTarget::Player(seat) => Some(AnnouncementSubject::Seat(seat)),
        AttackTarget::Planeswalker(id) | AttackTarget::Battle(id) => {
            object_decision_source(state, id).map(AnnouncementSubject::Object)
        }
    }
}

/// CR 508.1b + CR 800.4a: the defender stop of a performance that ended `last` after `repetitions`
/// counted repetitions on `frame`: when it stopped at its holder's declare-attackers prompt with
/// some recorded attacker's defender (its `declared` pin at that index, else its record) not
/// among those the attacker may attack, or at a trigger's target prompt ([`announced_stop`]). A
/// `Departed` repetition is counted and a `Refused` one is not, so the stopped repetition's index
/// is `repetitions` less one for a counted one.
fn defender_stop(
    items: &[PeriodItem],
    frame: &GameState,
    declared: Option<&DecisionTemplate>,
    last: &CycleEnd,
    repetitions: u32,
) -> Option<DefenderStop> {
    use crate::analysis::decision_template::take_answer;
    if !matches!(last, CycleEnd::Departed(_) | CycleEnd::Refused(_)) {
        return None;
    }
    let index = repetitions.checked_sub(u32::from(last.performed()))?;
    if let WaitingFor::TriggerTargetSelection {
        source_id: Some(source_id),
        ..
    } = frame.waiting_for
    {
        return announced_stop(frame, declared, source_id, index);
    }
    let WaitingFor::DeclareAttackers {
        player,
        valid_attack_targets_by_attacker: Some(by_attacker),
        ..
    } = &frame.waiting_for
    else {
        return None;
    };
    let item = items.iter().find(|item| {
        item.seat == *player && matches!(item.action, GameAction::DeclareAttackers { .. })
    })?;
    let GameAction::DeclareAttackers { attacks, .. } = rebound(item, frame) else {
        return None;
    };
    let mut stopped = Vec::new();
    for (attacker, recorded) in attacks {
        let legal = by_attacker.get(&attacker).map_or(&[][..], Vec::as_slice);
        let pinned = declared.and_then(|template| {
            take_answer(
                template,
                index,
                frame,
                ChoicePoint::AttackTarget,
                |source| crate::game::engine::slot_source_prompted(frame, source, attacker),
            )
        });
        let answer = match pinned {
            None => Some(recorded),
            Some(decision) => pinned_defender(decision, legal),
        };
        if answer.is_some_and(|answer| legal.contains(&answer)) {
            continue;
        }
        let Some(slot) = object_decision_source(frame, attacker)
            .map(|source| DecisionSlot::first(source, ChoicePoint::AttackTarget))
        else {
            continue;
        };
        let Some(subject) = defender_subject(recorded, frame) else {
            continue;
        };
        let schedule = declared_schedule(declared, frame, ChoicePoint::AttackTarget, attacker)
            .and_then(|(_, schedule)| segments(schedule))
            .unwrap_or_else(|| vec![(0, Ranking::one(subject))]);
        stopped.push((slot, schedule, legal));
    }
    let ((_, _, first), rest) = stopped.split_first()?;
    let candidates = first
        .iter()
        .filter(|target| rest.iter().all(|(_, _, legal)| legal.contains(target)))
        .filter_map(|&target| defender_subject(target, frame))
        .collect();
    Some(DefenderStop {
        index,
        slots: stopped
            .into_iter()
            .map(|(slot, schedule, _)| (slot, schedule))
            .collect(),
        candidates,
    })
}

/// CR 603.3d + CR 601.2c: the stop of a performance that ended at the target prompt of
/// `source_id`'s trigger because the seat `declared` names at that slot at `index` has left the
/// game; the walk tries instead the seats the active player may attack (CR 508.1b), a subset of
/// what the trigger may target. A seat still in the game replays as declared.
fn announced_stop(
    frame: &GameState,
    declared: Option<&DecisionTemplate>,
    source_id: ObjectId,
    index: u32,
) -> Option<DefenderStop> {
    use crate::game::combat::AttackTarget;
    let (slot, schedule) =
        declared_schedule(declared, frame, ChoicePoint::AnnouncedTarget, source_id)?;
    let AnnouncementSubject::Seat(seat) = schedule.ranking_at(index)?.head() else {
        return None;
    };
    if crate::game::players::is_alive(frame, *seat) {
        return None;
    }
    let candidates = crate::game::combat::get_valid_attack_targets(frame)
        .into_iter()
        .filter_map(|target| match target {
            AttackTarget::Player(seat) => Some(AnnouncementSubject::Seat(seat)),
            AttackTarget::Planeswalker(_) | AttackTarget::Battle(_) => None,
        })
        .collect();
    Some(DefenderStop {
        index,
        slots: vec![(slot.clone(), segments(schedule)?)],
        candidates,
    })
}

/// One performed declaration a defender walk ranks: its choices, how far it reached, where it
/// stopped for a defender, and what its caller publishes for it.
pub(crate) struct DefenderRun<T> {
    declared: Vec<PinnedDecision>,
    /// The count it is offered at, then the most a player may name.
    reach: (u32, u32),
    stop: Option<DefenderStop>,
    /// The stops of the other declarations its performance made.
    others: Vec<DefenderStop>,
    /// CR 104.1: its proposer, when its performance ended the game with the proposer winning.
    winner: Option<PlayerId>,
    offer: T,
}

/// CR 508.1b + CR 733.2a: `declared` with each slot `stop` stopped answering `candidate` from the
/// stopped repetition on, its earlier repetitions keeping what its performance declared there.
fn extend_defenders(
    declared: &[PinnedDecision],
    stop: &DefenderStop,
    candidate: &AnnouncementSubject,
) -> Vec<PinnedDecision> {
    let mut extended = declared.to_vec();
    for (slot, schedule) in &stop.slots {
        let mut schedule = schedule.clone();
        schedule.retain(|(start, _)| *start < stop.index);
        schedule.push((stop.index, Ranking::one(candidate.clone())));
        let pin = PinnedDecision::Targets {
            slot: slot.clone(),
            targets: vec![TargetPin::Scheduled(TargetSchedule::Piecewise(schedule))],
        };
        match extended.iter_mut().find(|pinned| pinned.slot() == slot) {
            Some(pinned) => *pinned = pin,
            None => extended.push(pin),
        }
    }
    extended
}

/// Which of the declarations a [`Performances`] performs it asks [`FrameEnd::survived`] about. One
/// that ends the game is always asked about.
#[derive(Clone, Copy)]
enum Asked {
    Every,
    /// None that stopped for a defender: another goes on from it.
    Unstopped,
    Nothing,
}

/// CR 733.2a: the run of [`defender_runs`] its proposer outlives furthest. The declarations are all
/// performed first, and how they turn out is asked from the furthest-reaching one down, until no
/// other could be offered at two repetitions more. The one kept is asked about in full, because an
/// offer publishes up to two declarations, each stamped with the count its proposer outlives.
fn outlived_run<T>(
    mut kept: DefenderRun<T>,
    run: &mut impl FnMut(Vec<PinnedDecision>, Asked) -> Option<DefenderRun<T>>,
) -> DefenderRun<T> {
    if kept.stop.is_none() && kept.others.is_empty() {
        return kept;
    }
    let mut runs = vec![(kept.reach, kept.declared.clone())];
    // The walk ranks how far each is performed, so one asked about must not outrank the others.
    kept.reach.0 = 0;
    let mut best = defender_runs(kept, &mut |declared| {
        let mut next = run(declared, Asked::Nothing)?;
        runs.push((next.reach, next.declared.clone()));
        next.reach.0 = 0;
        Some(next)
    });
    runs.sort_by_key(|((outlived, named), _)| std::cmp::Reverse((*named, *outlived)));
    for ((_, named), declared) in runs {
        if best.reach.0 > 0 && named <= best.reach.0 + 1 {
            break;
        }
        if let Some(asked) = run(declared, Asked::Every).filter(|asked| asked.reach > best.reach) {
            best = asked;
        }
    }
    best
}

/// CR 733.2a + CR 508.1b + CR 800.4a: the furthest-reaching run of the defender-order tree below
/// `kept`, each candidate at a stop declared through `run` (`None`: an offer the caller cannot
/// state). Every candidate's run is completed before it is ranked, because a seat's permanents
/// leave with it (CR 800.4a), so runs that tie at the next stop can end apart. Ties go to the
/// first candidate, and `kept` stands unless a run reaches further. When the walk is cut short,
/// the kept run finishes greedily, one candidate run per candidate at each stop it meets.
fn defender_runs<T, F: FnMut(Vec<PinnedDecision>) -> Option<DefenderRun<T>>>(
    kept: DefenderRun<T>,
    run: &mut F,
) -> DefenderRun<T> {
    // CR 104.1 + CR 104.2a: a kept run that ends the game with its proposer winning is not walked;
    // a run that reaches further wins later or not at all.
    if kept.winner.is_some() {
        return kept;
    }
    let mut budget = DEFENDER_RUNS;
    let mut kept = match walk_defenders(kept, run, &mut budget) {
        std::ops::ControlFlow::Continue(kept) => return kept,
        std::ops::ControlFlow::Break(kept) => kept,
    };
    while let Some(stop) = kept.stop.clone() {
        let mut grown: Option<DefenderRun<T>> = None;
        for candidate in &stop.candidates {
            #[cfg(feature = "test-support")]
            crate::game::perf_counters::record_defender_run();
            let Some(next) = run(extend_defenders(&kept.declared, &stop, candidate)) else {
                continue;
            };
            if next.reach > grown.as_ref().map_or(kept.reach, |grown| grown.reach) {
                grown = Some(next);
            }
        }
        match grown {
            Some(grown) => kept = grown,
            None => break,
        }
    }
    kept
}

/// The depth-first walk [`defender_runs`] makes, one unit of `budget` per run; `Break` carries the
/// furthest run made when a candidate is reached with no budget left.
fn walk_defenders<T, F: FnMut(Vec<PinnedDecision>) -> Option<DefenderRun<T>>>(
    kept: DefenderRun<T>,
    run: &mut F,
    budget: &mut usize,
) -> std::ops::ControlFlow<DefenderRun<T>, DefenderRun<T>> {
    use std::ops::ControlFlow;
    let stops: Vec<DefenderStop> = kept.stop.iter().chain(&kept.others).cloned().collect();
    let declared = kept.declared.clone();
    let mut best = kept;
    for (stop, candidate) in stops.iter().flat_map(|stop| {
        stop.candidates
            .iter()
            .map(move |candidate| (stop, candidate))
    }) {
        if *budget == 0 {
            return ControlFlow::Break(best);
        }
        *budget -= 1;
        #[cfg(feature = "test-support")]
        crate::game::perf_counters::record_defender_run();
        let Some(next) = run(extend_defenders(&declared, stop, candidate)) else {
            continue;
        };
        let (cut, completed) = match walk_defenders(next, run, budget) {
            ControlFlow::Continue(completed) => (false, completed),
            ControlFlow::Break(completed) => (true, completed),
        };
        if completed.reach > best.reach {
            best = completed;
        }
        if cut {
            return ControlFlow::Break(best);
        }
    }
    ControlFlow::Continue(best)
}

/// One performed declaration: its pins, its bound, its record, its defender stop, the repetitions
/// it counted, the most of them its proposer outlives and where its last attempted one started.
struct Performed {
    pins: Option<Vec<PinnedDecision>>,
    until: crate::game::period_batch::Until,
    record: PerformedReach,
    stop: Option<DefenderStop>,
    repetitions: u32,
    survived: u32,
    from: Option<ResumePoint>,
    libraries: Vec<u32>,
}

/// The declarations performed from one offer frame, each kept with its record and defender stop:
/// a performance is a function of the frame, the period, the declaration's pins and its bound
/// (CR 733.2a), so an equal declaration is not performed again.
struct Performances<'a> {
    start: &'a GameState,
    items: &'a [PeriodItem],
    reach: PeriodReach,
    standing_depth: usize,
    holder: PlayerId,
    charge: Option<PlayerId>,
    performed: Vec<Performed>,
    asked: Asked,
}

impl<'a> Performances<'a> {
    fn new(
        start: &'a GameState,
        items: &'a [PeriodItem],
        reach: PeriodReach,
        standing_depth: usize,
        holder: PlayerId,
        charge: Option<PlayerId>,
    ) -> Self {
        Self {
            start,
            items,
            reach,
            standing_depth,
            holder,
            charge,
            performed: Vec::new(),
            asked: Asked::Unstopped,
        }
    }

    /// CR 733.2a: the first repetition (1 is the offer's first) at which `declared`, a walk's kept
    /// declaration over `frame`'s points, performed to `count`, answers a prompt otherwise than
    /// `measured`, the record the statement was measured with; `None` when it answers as it.
    fn walked_until(
        &self,
        frame: &GameState,
        declared: &[PinnedDecision],
        measured: &[PinnedDecision],
        count: u32,
    ) -> Option<u32> {
        if declared == measured {
            return None;
        }
        let points = crate::game::engine::pinned_decisions_to_points(declared, frame, self.holder)?;
        let template = crate::game::engine::pin_observed_declaration(
            frame,
            self.holder,
            &points,
            &[],
            declared,
        )?;
        let run = perform_declared_to(
            self.start,
            None,
            self.items,
            self.reach,
            self.standing_depth,
            self.holder,
            Some(&template),
            crate::game::period_batch::Until::Count(count),
            self.charge,
            crate::game::period_batch::Starts::Dropped,
            Some(measured),
        );
        run.reanswered.map(|first| first + 1)
    }

    /// `declared`'s record to `until` from the frame and its defender stop, performed once.
    fn perform(
        &mut self,
        declared: Option<&DecisionTemplate>,
        until: crate::game::period_batch::Until,
    ) -> (PerformedReach, Option<DefenderStop>, [u32; 2], Vec<u32>) {
        #[cfg(feature = "test-support")]
        crate::game::perf_counters::record_declared_performance_request();
        let pins = declared.map(|template| &template.decisions);
        if let Some(done) = self
            .performed
            .iter()
            .find(|done| done.pins.as_ref() == pins && done.until == until)
            .filter(|done| done.survived > 0 || !matches!(self.asked, Asked::Every))
        {
            return (
                done.record.clone(),
                done.stop.clone(),
                [done.repetitions, done.survived],
                done.libraries.clone(),
            );
        }
        // CR 733.2a: a declaration answering an earlier one alike up to that one's last start
        // performs the same repetitions there, so it performs only what follows.
        let point = self
            .performed
            .iter()
            .filter_map(|done| {
                let from = done.from.as_ref()?;
                let index = from.start.index;
                if index == 0 || !answer_alike(done.pins.as_deref(), pins.map(Vec::as_slice), index)
                {
                    return None;
                }
                Some((from, until.resumed(index, &from.departures)?))
            })
            .fold(
                None,
                |best: Option<(&ResumePoint, _)>, (from, bound)| match best {
                    Some((kept, _)) if kept.start.index >= from.start.index => best,
                    _ => Some((from, bound)),
                },
            );
        let run = match point {
            Some((from, bound)) => {
                let resumed = perform_declared_to(
                    self.start,
                    Some(from),
                    self.items,
                    self.reach,
                    self.standing_depth,
                    self.holder,
                    declared,
                    bound,
                    self.charge,
                    crate::game::period_batch::Starts::KeepLast,
                    None,
                );
                #[cfg(any(test, feature = "test-support"))]
                check_resumed(&resumed, || {
                    perform_declared_to(
                        self.start,
                        None,
                        self.items,
                        self.reach,
                        self.standing_depth,
                        self.holder,
                        declared,
                        until,
                        self.charge,
                        crate::game::period_batch::Starts::Dropped,
                        None,
                    )
                });
                resumed
            }
            None => {
                #[cfg(feature = "test-support")]
                crate::game::perf_counters::record_declared_performance();
                perform_declared_to(
                    self.start,
                    None,
                    self.items,
                    self.reach,
                    self.standing_depth,
                    self.holder,
                    declared,
                    until,
                    self.charge,
                    crate::game::period_batch::Starts::KeepLast,
                    None,
                )
            }
        };
        let end = FrameEnd {
            payments: std::cell::RefCell::new(run.payments.clone()),
            ..FrameEnd::of(self.start, self.holder, self.reach, self.standing_depth)
        };
        let start = (run.from.as_ref()).map(|from| (from.start.index, &from.start.state));
        let held = [start, Some((run.survival.stands_at, &run.frame))];
        let most = run.record.reach;
        let stop = defender_stop(self.items, &run.frame, declared, &run.last, run.repetitions);
        let asked = match self.asked {
            Asked::Every => true,
            Asked::Unstopped => stop.is_none(),
            Asked::Nothing => false,
        };
        let survived = if asked || run.record.ending.is_some() {
            (end.survived(self.start, self.items, declared, most, held, &run.survival))
                .unwrap_or_else(|| leave_to_take(most))
        } else {
            0
        };
        self.performed.push(Performed {
            pins: pins.cloned(),
            until,
            record: run.record.clone(),
            stop: stop.clone(),
            repetitions: run.repetitions,
            survived,
            from: run.from,
            libraries: run.libraries.clone(),
        });
        (run.record, stop, [run.repetitions, survived], run.libraries)
    }
}

#[cfg(any(test, feature = "test-support"))]
thread_local! {
    /// The resumed performances checked, and those of them whose library record holds entries.
    static RESUMED_CHECKS: std::cell::Cell<Option<(u32, u32)>> =
        const { std::cell::Cell::new(None) };
}

/// While held, every declared performance resumed from an earlier one's start on this thread is
/// performed again from the frame and must reach the same record, ending, repetitions and position.
#[cfg(any(test, feature = "test-support"))]
pub struct ResumedRunsChecked(Option<(u32, u32)>);

#[cfg(any(test, feature = "test-support"))]
impl ResumedRunsChecked {
    pub fn enter() -> Self {
        Self(RESUMED_CHECKS.with(|checks| checks.replace(Some((0, 0)))))
    }

    /// The resumed performances checked since `enter`.
    pub fn checked(&self) -> u32 {
        RESUMED_CHECKS.with(|checks| checks.get().map_or(0, |(checked, _)| checked))
    }

    /// The checked ones whose library record holds entries.
    pub fn recorded(&self) -> u32 {
        RESUMED_CHECKS.with(|checks| checks.get().map_or(0, |(_, recorded)| recorded))
    }
}

#[cfg(any(test, feature = "test-support"))]
impl Drop for ResumedRunsChecked {
    fn drop(&mut self) {
        RESUMED_CHECKS.with(|checks| checks.set(self.0));
    }
}

#[cfg(any(test, feature = "test-support"))]
fn check_resumed(resumed: &DeclaredRun, whole: impl FnOnce() -> DeclaredRun) {
    if RESUMED_CHECKS.with(std::cell::Cell::get).is_none() {
        return;
    }
    let mut whole = whole();
    assert!(
        resumed.record == whole.record
            && resumed.last == whole.last
            && resumed.repetitions == whole.repetitions
            && resumed.libraries == whole.libraries,
        "a resumed performance reaches what its run from the frame reaches"
    );
    assert_eq!(resumed.frame.waiting_for, whole.frame.waiting_for);
    // The rules journal is schedule state, like the order memory.
    whole.frame.resolved_rules_journal = resumed.frame.resolved_rules_journal.clone();
    assert!(
        crate::analysis::repetition_delta::repetition_states_equal(&resumed.frame, &whole.frame),
        "a resumed performance ends at the position its run from the frame ends at"
    );
    let recorded = u32::from(!resumed.libraries.is_empty());
    RESUMED_CHECKS.with(|checks| {
        checks.set(
            checks
                .get()
                .map(|(checked, records)| (checked + 1, records + recorded)),
        )
    });
}

/// CR 733.2a: performs the offer's own declaration and its suggestion — of two witnesses, the one
/// that reaches further — to the count the threshold authority published,
/// publishes the count the suggestion's proposer outlives (the own's without one; the recorded
/// answers' without either),
/// withdraws a suggestion that reaches no further than the own, and returns the declarations'
/// records with the defender stop of the record it publishes and those of the other declarations
/// it performs.
fn perform_published(
    parts: &mut BoundedOfferParts,
    performances: &mut Performances<'_>,
) -> (
    Vec<PerformedReach>,
    Option<PerformedReach>,
    Option<DefenderStop>,
    Vec<DefenderStop>,
) {
    use crate::analysis::decision_template::{IterationCount, ReplayMode};
    let IterationCount::Fixed(n) = parts.schema.iteration_count else {
        return (Vec::new(), None, None, Vec::new());
    };
    let mut all = Vec::new();
    let mut perform = |declared: Option<&DecisionTemplate>| {
        let (record, stop, [_, survived], _) = performances.perform(
            declared,
            crate::game::period_batch::Until::PastDepartures(n),
        );
        all.extend(stop.clone());
        (record, (stop, survived))
    };
    let mut recorded = None;
    let mut performed = Vec::new();
    let mut published = None;
    if parts.declaration.is_none() && parts.schema.suggested_declaration.is_none() {
        // Kept out of `performed`, where a record makes a take conform to a declaration, which this
        // offer has none of; the take reads it as `recorded`.
        let (record, stop) = perform(None);
        recorded = Some(record.clone());
        published = Some((record, stop));
    }
    let mut stops = Vec::new();
    for declaration in [
        parts.declaration.as_mut(),
        parts.schema.suggested_declaration.as_mut(),
    ]
    .into_iter()
    .flatten()
    {
        let (record, stop) = perform(Some(&*declaration));
        declaration.replay = ReplayMode::Scheduled {
            count: IterationCount::Fixed(stop.1),
        };
        published = Some((record.clone(), stop.clone()));
        performed.push(record);
        stops.push(stop);
    }
    if let (Some(mut other), [_, suggestion]) =
        (parts.other_suggestion.take(), performed.as_mut_slice())
    {
        let (record, stop) = perform(Some(&other));
        if record.reach > suggestion.reach {
            other.replay = ReplayMode::Scheduled {
                count: IterationCount::Fixed(stop.1),
            };
            parts.schema.suggested_declaration = Some(other);
            published = Some((record.clone(), stop));
            *suggestion = record;
        }
    }
    if let ([own, suggestion], Some(_)) = (performed.as_slice(), &parts.declaration) {
        if suggestion.reach <= own.reach {
            parts.schema.suggested_declaration = None;
            published = Some((own.clone(), stops.swap_remove(0)));
        }
    }
    let (published, stop) = published.unzip();
    let (stop, survived) = stop.unzip();
    if let Some((record, survived)) = published.zip(survived) {
        parts.schema.iteration_count = IterationCount::Fixed(survived);
        parts.schema.deliverable_capacity = record.reach;
        // CR 800.4a: a performance that went on past a departure measured the bound itself.
        if record.reach > n {
            parts.schema.repetition_bound =
                crate::analysis::decision_template::RepetitionBound::Measured;
        }
        parts.predicted_winner = record.ending.map(|(_, winner)| winner);
        // A performed offer is labelled by what its performance reached: the win its recorded
        // reasons name, at the count that reaches it, or no win at all.
        (parts.certificate.win_kind, parts.certificate.win_kind_at) = record
            .ending
            .map_or((None, None), |(kind, _)| (Some(kind), Some(record.reach)));
    }
    let stop = stop.flatten();
    let others = all
        .into_iter()
        .filter(|other| {
            stop.as_ref().is_none_or(|stop| {
                stop.index != other.index
                    || stop
                        .slots
                        .iter()
                        .map(|(slot, _)| slot)
                        .ne(other.slots.iter().map(|(slot, _)| slot))
            })
        })
        .collect();
    (performed, recorded, stop, others)
}

/// Every span the current trace names, with the confirmer's verdict on each at `state`, which
/// must be a priority frame: the triggered abilities its first cycle resolved, or the refusal.
#[cfg(any(test, feature = "test-support"))]
pub fn confirm_for_tests(state: &GameState) -> Vec<(NamedSpan, Result<Vec<String>, OfferRefusal>)> {
    play_trace::current_named(state)
        .into_iter()
        .map(|span| {
            (
                span,
                confirm(state, span).map(|confirmation| confirmation.performed),
            )
        })
        .collect()
}

/// The authoritative reading of the mandatory span `span` at `state`: whether the outcome
/// certificate covers it, and its decision profile.
#[cfg(any(test, feature = "test-support"))]
pub fn mandatory_reading_for_tests(
    state: &GameState,
    span: NamedSpan,
) -> Option<(bool, crate::types::game_state::LoopDecisionProfile)> {
    mandatory_reading(state, span, ReadOn::Game)
        .map(|reading| (reading.certificate.is_some(), reading.profile))
}

/// The count an offer of the mandatory span `span` at `state` names when no condition is on its way
/// to a crossing.
#[cfg(any(test, feature = "test-support"))]
pub fn mandatory_offered_count_for_tests(
    state: &GameState,
    span: NamedSpan,
) -> Option<crate::analysis::decision_template::IterationCount> {
    mandatory_reading(state, span, ReadOn::Holder).map(|reading| {
        reading
            .offered
            .count(state, span, &reading.delta, Approach::Stalled)
    })
}

/// CR 608.1: one cycle of the span `state`'s trace last offered, replayed from `state` as its
/// acting player's priority frame; the printed identity of each triggered ability it resolved, in
/// order. `None` when nothing was offered.
#[cfg(any(test, feature = "test-support"))]
pub fn performed_for_tests(state: &GameState) -> Option<Result<Vec<String>, OfferRefusal>> {
    let span = play_trace::play_trace_view(state)?.offered?;
    let holder = state.waiting_for.acting_player()?;
    let entries = play_trace::span_entries(state, span)?;
    let PeriodRead { items, standing } = period_items(entries, span, state);
    let standing_depth = period_standing(entries, span, state);
    let mut frame = state.clone();
    frame.waiting_for = WaitingFor::Priority { player: holder };
    crate::game::priority::clear_pass_automation_for_probe(&mut frame);
    let _probe = SimulationProbeGuard::enter();
    let frame = crate::game::visibility::proposer_hidden_view(&frame, holder);
    let end = FrameEnd::of(&frame, holder, span.reach, standing_depth).with_standing(standing);
    let mut replay = frame.clone();
    Some(replay_cycle(
        &mut replay,
        &items,
        &end,
        &mut Vec::new(),
        None,
        &mut Vec::new(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::ability_scan::{ComparatorRead, ConditionComparator, ReadScope};
    use crate::game::engine::apply;
    use crate::types::ability::QuantityExpr;
    use crate::types::actions::DebugAction;
    use crate::types::game_state::{
        AutoPassMode, StackResolutionAutoPassOverlay, StackResolutionBudget, StackResolutionPolicy,
        StackResolutionSession, TurnBoundary,
    };
    use crate::types::player::PlayerId;

    fn with_stack(ids: &[u64]) -> GameState {
        use crate::types::ability::{Effect, QuantityExpr, ResolvedAbility, TargetFilter};
        use crate::types::game_state::{StackEntry, StackEntryKind};
        let mut state = GameState::new_two_player(7);
        state.stack.extend(ids.iter().map(|&id| StackEntry {
            id: ObjectId(id),
            source_id: ObjectId(500),
            controller: PlayerId(0),
            kind: StackEntryKind::TriggeredAbility {
                source_id: ObjectId(500),
                ability: Box::new(ResolvedAbility::new(
                    Effect::GainLife {
                        amount: QuantityExpr::Fixed { value: 1 },
                        player: TargetFilter::Controller,
                    },
                    vec![],
                    ObjectId(500),
                    PlayerId(0),
                )),
                condition: None,
                trigger_event: None,
                description: None,
                source_name: String::new(),
                subject_match_count: None,
                damage_total: None,
                die_result: None,
                provenance: None,
            },
        }));
        state
    }

    /// CR 733.2a: a scan lists every pair's and event's sources in order, and its bookmarks span
    /// exactly the frame pairs and events inside its first ranges.
    #[test]
    fn a_source_scan_bookmarks_the_pairs_and_events_of_its_first_ranges() {
        let frame = |ids: &[u64]| {
            let mut state = with_stack(ids);
            for entry in state.stack.iter_mut() {
                entry.source_id = ObjectId(entry.id.0 + 500);
            }
            state
        };
        let frames = [frame(&[1, 2, 3]), frame(&[1, 2]), frame(&[1]), frame(&[])];
        let events = [
            GameEvent::NinjutsuActivated {
                player_id: PlayerId(0),
                source_id: ObjectId(601),
            },
            GameEvent::ReplacementApplied {
                source_id: ObjectId(602),
                event_type: String::new(),
            },
            GameEvent::NinjutsuActivated {
                player_id: PlayerId(0),
                source_id: ObjectId(603),
            },
        ];
        let sources = |ids: &[u64]| ExecutedSources {
            sources: ids.iter().map(|&id| ObjectId(id)).collect(),
            found: BTreeSet::new(),
        };
        let scan = SourceScan::of(&frames, &events, 1..3, 1..2);
        let listed: Vec<_> = [503, 502, 501, 601, 602, 603].map(ObjectId).into();
        assert_eq!(scan.sources, listed);
        assert_eq!(scan.first, [1..2, 4..5]);
        assert_eq!(scan.first(), sources(&[502, 602]));
        assert_eq!(
            scan.first(),
            SourceScan::of(&frames[1..3], &events[1..2], 0..0, 0..0).all()
        );
        assert_eq!(scan.all(), sources(&[501, 502, 503, 601, 602, 603]));
    }

    /// CR 104.4b: over every comparator and every pair of nearby margins, the awaited answer and its
    /// distance are what stepping along the margins finds: the answer changed between the pair, or
    /// the first other answer past the second in the direction of travel. The last rows reach as
    /// far as two `i32` sides can lie apart.
    #[test]
    fn an_awaited_crossing_is_the_next_change_of_answer_along_the_margins() {
        use Comparator::{EQ, GE, GT, LE, LT, NE};
        for comparator in [GT, LT, GE, LE, EQ, NE] {
            let holds = |margin: i64| comparator.evaluate(margin as i32, 0);
            for first in -6..=6i64 {
                for second in -6..=6i64 {
                    let step = (second - first).signum();
                    let expected = if step == 0 {
                        None
                    } else if holds(first) != holds(second) {
                        Some(holds(second))
                    } else {
                        (1..20)
                            .map(|steps| holds(second + step * steps))
                            .find(|&answer| answer != holds(second))
                    };
                    let row = format!("{comparator:?} {first} -> {second}");
                    assert_eq!(awaited_answer(comparator, first, second), expected, "{row}");
                    let Some(answer) = expected else { continue };
                    let nearest = (0..20)
                        .find(|&away| {
                            holds(first + away) == answer || holds(first - away) == answer
                        })
                        .expect("the answer lies nearby");
                    assert_eq!(distance(comparator, answer, first), nearest, "{row}");
                    assert!(nearest >= 1, "{row}");
                }
            }
        }
        let far = i64::from(i32::MAX) - i64::from(i32::MIN);
        assert_eq!(awaited_answer(GE, -far, 1 - far), Some(true));
        assert_eq!(distance(GE, true, -far), far);
        assert_eq!(awaited_answer(GE, 1 - far, -far), None);
        assert_eq!(awaited_answer(EQ, -far, far), None);
        assert_eq!(awaited_answer(LT, far, far - 1), Some(true));
        assert_eq!(distance(LT, true, far), far + 1);
    }

    /// CR 603.3b + CR 733.2a: a prompt past the record with no departure takes the first recorded
    /// order naming every trigger it asks about, in that order; a trigger no recorded order names,
    /// or an equal trigger ranked past every recorded one, leaves it uncovered. A is Intruder
    /// Alarm's ("Whenever a creature enters, untap all creatures."), B Impact Tremors' ("Whenever a
    /// creature you control enters, this enchantment deals 1 damage to each opponent."), and C
    /// Soul Warden's ("Whenever another creature enters, you gain 1 life."). No printed board was
    /// found that reaches an uncovered prompt with no departure; the nearest is Chatterfang,
    /// Squirrel General's, whose `[Intruder Alarm, Intruder Alarm]` rank pair is recorded
    /// (CR 603.2c).
    #[test]
    fn a_prompt_past_the_record_takes_only_a_covering_recorded_order() {
        use crate::game::scenario::GameScenario;
        const ALARM: &str = "Creatures don't untap during their controllers' untap steps.\nWhenever a creature enters, untap all creatures.";
        const TREMORS: &str = "Whenever a creature you control enters, this enchantment deals 1 damage to each opponent.";
        const WARDEN: &str = "Whenever another creature enters, you gain 1 life.";
        let mut scenario = GameScenario::new();
        let alarm = scenario
            .add_enchantment_from_oracle(PlayerId(0), "Intruder Alarm", ALARM)
            .id();
        let tremors = scenario
            .add_enchantment_from_oracle(PlayerId(0), "Impact Tremors", TREMORS)
            .id();
        let warden = scenario
            .add_creature_from_oracle(PlayerId(0), "Soul Warden", 1, 1, WARDEN)
            .id();
        let state = scenario.build().state().clone();
        let key = |id: ObjectId, rank: usize| -> OrderKey {
            let trigger = state.objects[&id]
                .trigger_definitions
                .iter_all()
                .find(|entry| {
                    entry.definition.mode == crate::types::triggers::TriggerMode::ChangesZone
                })
                .expect("an enters trigger");
            let execute = trigger.definition.execute.as_deref().expect("an effect");
            let mut ability =
                crate::game::ability_utils::build_resolved_from_def(execute, id, PlayerId(0));
            crate::game::triggers::normalize_ability_identity(&mut ability);
            ((id, Box::new(ability)), rank)
        };
        let (a, b, c) = (key(alarm, 0), key(tremors, 0), key(warden, 0));
        let recorded = vec![vec![a.clone(), b.clone()]];
        assert_eq!(
            covering_order(&[b.clone(), a.clone()], &recorded),
            Some(vec![1, 0]),
            "reach: the covered prompt is answered in the recorded order"
        );
        assert_eq!(covering_order(&[a.clone(), c], &recorded), None);
        assert_eq!(
            covering_order(&[a.clone(), key(alarm, 1), b.clone()], &recorded),
            None
        );
    }

    /// Which offer of a mandatory loop [`first_mandatory_recurrence`] reads.
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum FrameAt {
        /// The first offer made for a recurrence span (CR 733.2a).
        Offer,
        /// The first such offer made after an earlier offer was declined (CR 733.2a).
        AfterDecline,
    }

    /// CR 733.2a + CR 733.5: a mandatory loop's recurrence offer read `at`, as the priority frame
    /// it was made at, the recurrence span it offered, and the offer's counted take.
    fn first_mandatory_recurrence(
        runner: &mut crate::game::scenario::GameRunner,
        at: FrameAt,
    ) -> (
        GameState,
        NamedSpan,
        crate::analysis::loop_check::CountedTake,
    ) {
        use crate::game::play_trace::{current_entries, current_named, NamingCause};
        let mut declined = false;
        for _ in 0..80 {
            let state = runner.state();
            match &state.waiting_for {
                WaitingFor::LoopShortcut {
                    proposer,
                    counted_take,
                    ..
                } => {
                    let end = current_entries(state).map(|entries| entries.len());
                    let offered = current_named(state).into_iter().rev().find(|span| {
                        span.cause == NamingCause::MandatoryRecurrence && Some(span.end) == end
                    });
                    if let Some(span) = offered.filter(|_| at == FrameAt::Offer || declined) {
                        let mut frame = state.clone();
                        frame.waiting_for = WaitingFor::Priority { player: *proposer };
                        return (frame, span, *counted_take);
                    }
                    runner
                        .act(GameAction::DeclineShortcut)
                        .expect("decline the offer");
                    declined = true;
                }
                WaitingFor::Priority { .. } => {
                    runner.act(GameAction::PassPriority).expect("pass priority");
                }
                // The trigger listed last goes on the stack last and resolves first. Animate
                // Dead's is listed first, so every other trigger resolves before the Dragon is
                // back and none is buried under the loop, as in the corpus.
                WaitingFor::OrderTriggers { triggers, .. } => {
                    let mut order: Vec<usize> = (0..triggers.len()).collect();
                    order.sort_by_key(|&index| {
                        state
                            .objects
                            .get(&triggers[index].source_id)
                            .is_none_or(|object| object.name != "Animate Dead")
                    });
                    runner
                        .act(GameAction::OrderTriggers { order })
                        .expect("order the triggers");
                }
                other => panic!("unexpected prompt {}", other.variant_name()),
            }
        }
        panic!("the loop never offered a mandatory recurrence read there");
    }

    /// CR 104.4b + CR 733.4: the MANDATORY-REPLAY caller over real damage history.
    ///
    /// Marauding Raptor ("Whenever another creature you control enters, this creature deals 2
    /// damage to it. ...") and Polyraptor ("Enrage — Whenever this creature is dealt damage,
    /// create a token that's a copy of this creature.") loop with no choice once Shock deals
    /// the first damage; the opponent's Prodigal Sorcerer is the out that turns the draw
    /// into an offer. The first offer is declined, and the next is made at a priority frame
    /// inside the loop. Every row of the damage journal
    /// was written by that play. The visit counter is reset, then `mandatory_period_holds`
    /// replays the offered span twice from that frame and covers its frames.
    ///
    /// What it shows: the period holds, and the whole replay, every cover comparison included,
    /// reads no journal row, because neither trigger in the loop reads a damage recipient.
    #[test]
    fn mandatory_replay_holds_over_a_real_damage_journal_without_reading_it() {
        use crate::game::scenario::GameScenario;
        use crate::types::game_state::{LoopDetectionMode, LOOP_DAMAGE_JOURNAL_VISITS};
        use crate::types::mana::{ManaType, ManaUnit};
        use crate::types::phase::Phase;

        let (p0, p1) = (PlayerId(0), PlayerId(1));
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        scenario.add_creature_from_oracle(
            p0,
            "Marauding Raptor",
            2,
            3,
            "Creature spells you cast cost {1} less to cast.\nWhenever another creature you control enters, this creature deals 2 damage to it. If a Dinosaur is dealt damage this way, this creature gets +2/+0 until end of turn.",
        );
        let polyraptor = scenario
            .add_creature_from_oracle(
                p0,
                "Polyraptor",
                5,
                5,
                "Enrage \u{2014} Whenever this creature is dealt damage, create a token that's a copy of this creature.",
            )
            .id();
        scenario.add_creature_from_oracle(
            p1,
            "Prodigal Sorcerer",
            1,
            1,
            "{T}: This creature deals 1 damage to any target.",
        );
        let shock = scenario
            .add_spell_to_hand_from_oracle(p0, "Shock", true, "Shock deals 2 damage to any target.")
            .id();
        scenario.with_mana_pool(
            p0,
            vec![ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![])],
        );
        let mut runner = scenario.build();
        runner.state_mut().loop_detection = LoopDetectionMode::Interactive;
        let _ = runner.cast(shock).target_object(polyraptor).commit();

        let (frame, span, _) = first_mandatory_recurrence(&mut runner, FrameAt::AfterDecline);
        let rows = frame.damage_dealt_this_turn.len();
        assert!(
            rows >= 3,
            "reach guard: play wrote the damage journal ({rows} rows) before the measurement"
        );

        LOOP_DAMAGE_JOURNAL_VISITS.with(|visits| visits.set(0));
        let held = mandatory_period_holds(&frame, span);
        let visits = LOOP_DAMAGE_JOURNAL_VISITS.with(std::cell::Cell::get);

        assert!(held.is_some(), "the mandatory token-copy period holds");
        assert_eq!(
            visits, 0,
            "{visits} journal visits through the mandatory replay over {rows} real rows"
        );
    }

    /// CR 104.4b + CR 733.2c + CR 733.4 + CR 608.2k: the MANDATORY-REPLAY caller settling a
    /// take that PERFORMS, while a real damage event waits under the loop for a real reader of
    /// its recipient. Every card is the printed card from the card database except Matsu-Tribe
    /// Sniper, which the test fixture lacks and which is built from its printed text and 1/1.
    ///
    /// P0's Animate Dead returns Grizzly Bears, then P0 casts Worldgorger Dragon ("When this
    /// creature enters, exile all other permanents you control. When this creature leaves the
    /// battlefield, return the exiled cards to the battlefield under their owners' control."),
    /// which exiles the Bears, Animate Dead and P0's Soul Warden ("Whenever another creature
    /// enters, you gain 1 life."). P1's Matsu-Tribe Sniper ("{T}: This creature deals 1 damage
    /// to target creature with flying. Whenever this creature deals damage to a creature, tap
    /// that creature and it doesn't untap during its controller's next untap step.") pings the
    /// Dragon; with the Sniper's trigger on the stack, P0 casts Murder on its own Dragon. The
    /// returned Animate Dead reanimates the Dragon, whose entry exiles it again: a loop with no
    /// choice in it, above the Sniper's trigger, which it never reaches (CR 405.5), and in
    /// which the Warden gains life each cycle. P1's Mountain and Lightning Bolt are the out
    /// that turns the loop into an offer (CR 733.5). The frame read is the one the engine offers
    /// the shortcut from (CR 733.2a), restored to the proposer's priority. The counters are reset
    /// there, then `mandatory_period_holds` replays the offered span and covers its frames.
    ///
    /// What it shows: the engine's offer carries a performing take; the period holds, so its take
    /// performs it; Soul Warden resolves twice each period (CR 603.6a), and the offered span
    /// records that whole period; the buried trigger owns the damage event and reads its
    /// recipient, so the replay's projections read the damage history play wrote; and they read
    /// it at most once per projection.
    #[test]
    fn mandatory_replay_performs_its_take_over_a_buried_damage_recipient_reader() {
        use crate::analysis::loop_check::CountedTake;
        use crate::analysis::resource::{
            loop_detect_cost, reset_loop_detect_cost, DAMAGE_RECIPIENT_JOURNAL_VISITS,
        };
        use crate::game::scenario::GameScenario;
        use crate::game::scenario_db::GameScenarioDbExt;
        use crate::test_support::shared_card_db;
        use crate::types::events::GameEvent;
        use crate::types::game_state::{LoopDetectionMode, StackEntryKind};
        use crate::types::mana::{ManaType, ManaUnit};
        use crate::types::phase::Phase;
        use crate::types::zones::Zone;

        let (p0, p1) = (PlayerId(0), PlayerId(1));
        let db = shared_card_db();
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let bears = scenario.add_real_card(p0, "Grizzly Bears", Zone::Graveyard, db);
        let animate = scenario.add_real_card(p0, "Animate Dead", Zone::Hand, db);
        let dragon = scenario.add_real_card(p0, "Worldgorger Dragon", Zone::Hand, db);
        // Gains P0 one life as each creature returns: the loop's progress axis.
        scenario.add_real_card(p0, "Soul Warden", Zone::Battlefield, db);
        // Not in the test card fixture: built from its printed Oracle text and its printed 1/1.
        let sniper = scenario
            .add_creature_from_oracle(
                p1,
                "Matsu-Tribe Sniper",
                1,
                1,
                "{T}: This creature deals 1 damage to target creature with flying.\nWhenever this creature deals damage to a creature, tap that creature and it doesn't untap during its controller's next untap step.",
            )
            .id();
        let murder = scenario.add_real_card(p0, "Murder", Zone::Hand, db);
        scenario.add_real_card(p1, "Mountain", Zone::Battlefield, db);
        scenario.add_real_card(p1, "Lightning Bolt", Zone::Hand, db);
        for seat in [p0, p1] {
            for _ in 0..10 {
                scenario.add_real_card(seat, "Swamp", Zone::Library, db);
            }
        }
        let unit = |kind| ManaUnit::new(kind, ObjectId(0), false, vec![]);
        scenario.with_mana_pool(
            p0,
            [
                (ManaType::Black, 6),
                (ManaType::Red, 4),
                (ManaType::Colorless, 4),
            ]
            .into_iter()
            .flat_map(|(kind, count)| std::iter::repeat_n(unit(kind), count))
            .collect(),
        );
        let mut runner = scenario.build();
        runner.state_mut().loop_detection = LoopDetectionMode::Interactive;
        let pass = |runner: &mut crate::game::scenario::GameRunner| {
            runner.act(GameAction::PassPriority).expect("pass priority");
        };
        let settle = |runner: &mut crate::game::scenario::GameRunner| loop {
            match &runner.state().waiting_for {
                WaitingFor::OrderTriggers { triggers, .. } => {
                    let order = (0..triggers.len()).collect();
                    runner
                        .act(GameAction::OrderTriggers { order })
                        .expect("order the triggers");
                }
                _ if runner.state().stack.is_empty() => break,
                _ => {
                    runner.act(GameAction::PassPriority).expect("pass priority");
                }
            }
        };
        drop(runner.cast(animate).target_object(bears).commit());
        settle(&mut runner);
        assert_eq!(runner.state().objects[&bears].zone, Zone::Battlefield);
        drop(runner.cast(dragon).commit());
        settle(&mut runner);
        assert_eq!(runner.state().objects[&dragon].zone, Zone::Battlefield);
        assert_eq!(
            runner.state().objects[&bears].zone,
            Zone::Exile,
            "reach guard: the Dragon's entry exiled the reanimated Bears"
        );
        // P1 takes priority on the empty stack and pings the Dragon.
        pass(&mut runner);
        runner
            .act(GameAction::ActivateAbility {
                source_id: sniper,
                ability_index: 0,
                payment_mode: crate::types::game_state::CastPaymentMode::Auto,
            })
            .expect("P1 activates the Sniper");
        while matches!(
            runner.state().waiting_for,
            WaitingFor::TargetSelection { .. }
        ) {
            runner
                .act(GameAction::ChooseTarget {
                    target: Some(crate::types::ability::TargetRef::Object(dragon)),
                })
                .expect("the Dragon is a creature with flying");
        }
        // Both players pass: the ping resolves and the Sniper's trigger goes on the stack.
        pass(&mut runner);
        pass(&mut runner);
        let reader_on_stack = |state: &GameState| {
            state.stack.iter().any(|entry| {
                entry.source_id == sniper
                    && matches!(
                        &entry.kind,
                        StackEntryKind::TriggeredAbility {
                            trigger_event: Some(GameEvent::DamageDealt { .. }),
                            ..
                        }
                    )
            })
        };
        assert!(
            reader_on_stack(runner.state()),
            "reach guard: the Sniper's damage trigger is on the stack"
        );
        let rows = runner.state().damage_dealt_this_turn.len();
        assert!(rows >= 1, "reach guard: the ping wrote its journal row");
        // P0, the active player, holds priority with the trigger on the stack and casts Murder
        // on its own Dragon above it.
        assert_eq!(runner.state().waiting_for.acting_players(), vec![p0]);
        drop(runner.cast(murder).target_object(dragon).commit());

        let (frame, span, offered) = first_mandatory_recurrence(&mut runner, FrameAt::Offer);
        assert!(
            reader_on_stack(&frame),
            "reach guard: the Sniper's trigger is still buried under the loop"
        );
        assert_eq!(
            offered,
            CountedTake::Performs,
            "the engine's offer carries a performing take"
        );
        reset_loop_detect_cost();
        DAMAGE_RECIPIENT_JOURNAL_VISITS.with(|visits| visits.set(0));
        let held = mandatory_period_holds(&frame, span);
        let scans = DAMAGE_RECIPIENT_JOURNAL_VISITS.with(std::cell::Cell::get);
        let projections = loop_detect_cost().projected_clones as usize;
        assert!(held.is_some(), "the period holds over the buried reader");
        // Replayed after the measured window so its projections are not counted above.
        let period = replay_period(&frame, span, None, None).expect("the period replays");
        assert_eq!(
            period
                .performed
                .iter()
                .filter(|name| *name == "Soul Warden")
                .count(),
            2,
            "CR 603.6a: the Warden sees the returning Bears and the Dragon: {:?}",
            period.performed
        );
        let spanned = crate::game::play_trace::span_entries(&frame, span)
            .expect("the offered span's entries")
            .iter()
            .skip(span.start)
            .take(span.end - span.start)
            .filter(|entry| {
                matches!(
                    entry.kind,
                    crate::game::play_trace::EntryKind::Resolution { .. }
                )
            })
            .count();
        assert_eq!(
            spanned,
            period.performed.len(),
            "CR 104.4b + CR 733.2a: the offered span records the whole period its replay performs"
        );
        assert!(
            scans >= rows,
            "reach guard: the buried reader made a projection read the history ({scans} visits)"
        );
        assert!(
            scans <= projections * rows,
            "{scans} recipient-scan visits over {projections} projections of {rows} rows"
        );
    }

    /// CR 603.2c + CR 603.3b: two occurrences equal in source and text are still two triggered
    /// abilities, so the orders tried at a point apply every order of the three.
    #[test]
    fn every_order_of_equal_occurrences_is_applied() {
        let occurrence = |name: &str| Occurrence {
            source_name: name.to_string(),
            description: None,
        };
        let point = ranked(vec![occurrence("T"), occurrence("T"), occurrence("X")]);
        let applied: std::collections::BTreeSet<Vec<usize>> = class_orders(&point)
            .iter()
            .filter_map(|order| order_indices(&point, order))
            .collect();
        assert_eq!(applied.len(), 6, "{applied:?}");
    }

    /// CR 603.3b + CR 733.2a: a recorded order answers a grown prompt by placing each further
    /// equal trigger beside its class, as the record placed that class, a class it never ordered
    /// last, and no other prompt.
    #[test]
    fn a_recorded_order_places_unrecorded_equal_triggers_beside_their_class() {
        let occurrence = |name: &str, text: &str| Occurrence::of(name, Some(&text.to_string()));
        let scute = occurrence(
            "Scute Swarm",
            "Whenever a land you control enters, create a 1/1 green Insect creature token. If you \
             control six or more lands, create a token that's a copy of ~ instead.",
        );
        let retreat = occurrence("Retreat to Coralhelm", "Whenever a land you control enters");
        let chancery = occurrence(
            "Azorius Chancery",
            "When ~ enters, return a land you control to its owner's hand.",
        );
        let carnival = occurrence(
            "Carnival of Souls",
            "Whenever a creature enters, you lose 1 life and add {B}.",
        );
        let labels =
            |occurrences: &[&Occurrence]| ranked(occurrences.iter().map(|&o| o.clone()).collect());
        let recorded = |prompt: &[Label], order: &[usize]| -> Vec<Label> {
            order.iter().map(|&at| prompt[at].clone()).collect()
        };
        let small = labels(&[&scute, &retreat, &chancery]);
        let grown = labels(&[&scute, &retreat, &chancery, &scute, &scute]);
        let record = recorded(&small, &[1, 0, 2]);
        assert_eq!(grown_order(&record, &grown), Some(vec![1, 0, 3, 4, 2]));
        // A class recorded twice takes its further triggers after its last recorded one.
        let larger = labels(&[&scute, &retreat, &chancery, &scute]);
        let split = recorded(&larger, &[0, 1, 3, 2]);
        assert_eq!(grown_order(&split, &grown), Some(vec![0, 1, 3, 4, 2]));
        // Larger, with the record's classes, but lacking its second Scute.
        let retreats = labels(&[&scute, &retreat, &chancery, &retreat, &retreat]);
        assert_eq!(
            grown_order(&recorded(&larger, &[1, 0, 3, 2]), &retreats),
            None
        );
        // Larger, holding every recorded trigger, but of a class the record never ordered.
        let mixed = labels(&[&scute, &carnival, &retreat, &chancery]);
        assert_eq!(grown_order(&record, &mixed), Some(vec![2, 0, 3, 1]));
        // No larger than the record, even where its indices differ from the record's labels.
        let reprinted = labels(&[&chancery, &scute, &retreat]);
        for prompt in [&small, &reprinted] {
            for order in [[0, 1, 2], [2, 0, 1], [1, 2, 0]] {
                assert_eq!(grown_order(&recorded(&small, &order), prompt), None);
            }
        }
    }

    /// CR 603.3b + CR 733.2a: a grown ordering prompt keeps the record's order by trigger, not by
    /// position, wherever in the prompt the triggers the record never saw stand; a prompt that has
    /// not grown, or no longer holds a trigger the record ordered, is not answered this way.
    /// CR 603.2c: a prompt holding the record several times over, each Goblin Krenko makes
    /// triggering Intruder Alarm and Soul Warden once, repeats its order.
    #[test]
    fn a_grown_ordering_prompt_keeps_the_record_by_trigger() {
        let occurrence = |name: &str| Occurrence {
            source_name: name.to_string(),
            description: None,
        };
        let recorded = ranked(vec![occurrence("B"), occurrence("A")]);
        // The record ordered B beneath A; a new A and a new C stand before both in the prompt.
        let prompt = ranked(vec![
            occurrence("A"),
            occurrence("C"),
            occurrence("A"),
            occurrence("B"),
        ]);
        assert_eq!(grown_order(&recorded, &prompt), Some(vec![3, 0, 2, 1]));
        assert_eq!(grown_order(&recorded, &recorded), None);
        let without_b = ranked(vec![occurrence("A"), occurrence("A"), occurrence("C")]);
        assert_eq!(grown_order(&recorded, &without_b), None);
        let doubled = ranked(["A", "B", "A", "B", "A"].map(occurrence).to_vec());
        assert_eq!(grown_order(&recorded, &doubled), Some(vec![1, 0, 3, 2, 4]));
    }

    /// CR 603.3b: an order sequence that ends the loop is found though every repeated order
    /// continues; with that sequence returning instead, the closure continues.
    #[test]
    fn a_mixed_order_that_ends_the_loop_is_found_by_the_frame_closure() {
        type Table = [[Option<usize>; 2]; 2];
        let closure = |table: &Table| {
            frame_closure(
                0usize,
                ORDER_EDGES,
                |_| (),
                |_| 2,
                |&node, order| table[node][order].ok_or(Halt::Ends),
                |seen, next| Ok(seen == next),
            )
        };
        let repeated_orders_continue = |table: &Table| {
            (0..2).all(|order| {
                let (mut node, mut seen) = (0, Vec::new());
                while !seen.contains(&node) {
                    seen.push(node);
                    let Some(next) = table[node][order] else {
                        return false;
                    };
                    node = next;
                }
                true
            })
        };
        let ends: Table = [[Some(0), Some(1)], [None, Some(1)]];
        let returns: Table = [[Some(0), Some(1)], [Some(0), Some(1)]];
        assert!(repeated_orders_continue(&ends));
        assert_eq!(
            (closure(&ends), closure(&returns)),
            (OptionProof::Ends, OptionProof::Continues)
        );
        let halted = |halt: Halt| {
            frame_closure(
                0usize,
                ORDER_EDGES,
                |_| (),
                |_| 2,
                |&node, order| returns[node][order].ok_or(Halt::Ends),
                |_, _| Err(halt),
            )
        };
        assert_eq!(
            (halted(Halt::Ends), halted(Halt::Undecided)),
            (OptionProof::Ends, OptionProof::Undecided)
        );
        let keyed = frame_closure(
            0usize,
            ORDER_EDGES,
            |&node| node,
            |_| 2,
            |&node, order| ends[node][order].ok_or(Halt::Ends),
            |_, _| Ok(true),
        );
        assert_eq!(
            keyed,
            OptionProof::Ends,
            "a cover is sought only at the same point"
        );
        assert!(
            [21, 34, 66]
                .into_iter()
                .all(|labels| order_count(labels) > ORDER_EDGES),
            "an order count past usize saturates past the budget"
        );
        let saturated = |root: usize| {
            frame_closure(
                root,
                ORDER_EDGES,
                |_| (),
                |&node| if node == 0 { usize::MAX } else { 1 },
                |_, _| Ok(0),
                |_, _| Ok(false),
            )
        };
        assert_eq!(
            (saturated(0), saturated(1)),
            (OptionProof::Undecided, OptionProof::Undecided)
        );
        let pending_saturates = frame_closure(
            2usize,
            ORDER_EDGES,
            |_| (),
            |&node| match node {
                2 => 2,
                1 => 1,
                _ => usize::MAX,
            },
            |_, order| Ok(1 - order),
            |_, _| Ok(false),
        );
        assert_eq!(pending_saturates, OptionProof::Undecided);
    }

    /// CR 104.4b: a refused ordered replay ends the loop only when the game ended or priority
    /// settled on an empty stack; any other refusal there stays undecided.
    #[test]
    fn a_refused_replay_ends_the_loop_only_when_it_settled_or_the_game_ended() {
        let empty = GameState::new_two_player(7);
        let mut ended = with_stack(&[1]);
        ended.game_end = Some(crate::types::game_state::GameEnd {
            winner: None,
            cause: crate::types::game_state::GameEndCause::Rules,
        });
        assert_eq!(
            (
                halt(&empty, &OfferRefusal::NoRecurrence),
                halt(&empty, &OfferRefusal::UnanswerablePrompt),
                halt(
                    &empty,
                    &OfferRefusal::UnpredictableOutcome {
                        source: OutcomeSource::Random
                    }
                ),
                halt(&with_stack(&[1]), &OfferRefusal::NoRecurrence),
                halt(&ended, &OfferRefusal::UnanswerablePrompt),
            ),
            (
                Halt::Ends,
                Halt::Undecided,
                Halt::Undecided,
                Halt::Undecided,
                Halt::Ends
            )
        );
    }

    /// CR 733.2a: a departure's second cycle excuses only the refusal its self-compared pair
    /// makes, never one the first pair makes.
    #[test]
    fn only_the_first_pairs_cover_is_read_for_a_departed_second_cycle() {
        use crate::analysis::resource::FodderCoverRefusal::BoardCover;
        assert_eq!(
            [vec![], vec![BoardCover]].map(|second| first_pair_certifies(
                &ObjectGrowthVerdict::FodderGrowth([vec![], second])
            )),
            [true, true]
        );
        assert!(!first_pair_certifies(&ObjectGrowthVerdict::FodderGrowth([
            vec![BoardCover],
            vec![]
        ])));
        assert!(!first_pair_certifies(
            &ObjectGrowthVerdict::ResourceRecurrence(None)
        ));
        assert!(first_pair_certifies(
            &ObjectGrowthVerdict::ResourceRecurrence(Some(RecurrenceCover::GrowthRead))
        ));
    }

    /// CR 603.3b + CR 603.3d: of one batch, a trigger targeted unasked below one whose target was
    /// prompted makes a recorded answer, and the prompted one makes none.
    #[test]
    fn an_unasked_target_below_a_prompted_one_is_credited_and_the_prompted_one_is_not() {
        use crate::analysis::decision_template::{
            DecisionGroupKey, DecisionKind, IterationCount, ReplayMode,
        };
        use crate::types::identifiers::CardId;
        use crate::types::zones::Zone;
        let mut state = with_stack(&[]);
        let source = |state: &mut GameState| {
            crate::game::zones::create_object(
                state,
                CardId(0),
                PlayerId(0),
                String::new(),
                Zone::Battlefield,
            )
        };
        let (unasked, prompted) = (source(&mut state), source(&mut state));
        for (id, trigger_source) in [(20, unasked), (21, prompted)] {
            let mut entry = with_stack(&[id]).stack[0].clone();
            entry.source_id = trigger_source;
            let StackEntryKind::TriggeredAbility { source_id, .. } = &mut entry.kind else {
                unreachable!("with_stack builds triggered abilities")
            };
            *source_id = trigger_source;
            state.stack.push_back(entry);
        }
        let pin = |source_id| PinnedDecision::Targets {
            slot: DecisionSlot::first(
                YieldTarget::ThisObject {
                    source_id,
                    incarnation: None,
                    trigger_description: None,
                },
                ChoicePoint::AnnouncedTarget,
            ),
            targets: Vec::new(),
        };
        let template = DecisionTemplate {
            owner: PlayerId(0),
            decisions: vec![pin(unasked), pin(prompted)],
            replay: ReplayMode::Scheduled {
                count: IterationCount::Fixed(1),
            },
            key: DecisionGroupKey::from_sources(&[], DecisionKind::LoopChoice),
        };
        let answer = PeriodItem {
            seat: PlayerId(0),
            action: GameAction::ChooseTarget { target: None },
            play: None,
            mandatory_answer: true,
            next_object_id: 0,
            minted_since: 0,
            repetition_since: 0,
            cost_move: None,
            point: None,
            ordered: None,
            trigger_source: None,
            top: None,
            hidden_read: None,
            searched_library: None,
            payments: Payments::default(),
        };
        let items = [answer.clone(), answer];
        let mut done = [false; 2];
        announced_declared(
            &state,
            &FrameEnd::of(&state, PlayerId(0), PeriodReach::InStep, state.stack.len()),
            &[ObjectId(21)],
            &items,
            &mut done,
            0..2,
            Some((&template, 0)),
        )
        .expect("both pins resolve");
        assert_eq!(done, [true, false]);
    }

    /// CR 616.1 + CR 733.2a: placing Battletide Alchemist before Fiendish Duo re-parks its
    /// "may prevent" as an accept/decline prompt; the order answers the order prompt, not that "may".
    #[test]
    fn a_replacement_order_pin_answers_the_order_prompt_and_not_its_sources_may() {
        use crate::analysis::decision_template::{
            DecisionGroupKey, DecisionKind, IterationCount, ReplayMode,
        };
        use crate::types::game_state::{ReplacementCandidateSummary, ReplacementChoiceKind};
        use crate::types::identifiers::CardId;
        use crate::types::zones::Zone;
        let mut state = with_stack(&[]);
        let mut source = |name: &str| {
            crate::game::zones::create_object(
                &mut state,
                CardId(0),
                PlayerId(0),
                name.to_string(),
                Zone::Battlefield,
            )
        };
        let (duo, alchemist) = (source("Fiendish Duo"), source("Battletide Alchemist"));
        let pin = |source_id, pos| PinnedDecision::Order {
            slot: DecisionSlot::first(
                object_decision_source(&state, source_id).expect("on the battlefield"),
                ChoicePoint::ReplacementOrder,
            ),
            pos,
        };
        let template = DecisionTemplate {
            owner: PlayerId(0),
            decisions: vec![pin(duo, 1), pin(alchemist, 0)],
            replay: ReplayMode::Scheduled {
                count: IterationCount::Fixed(1),
            },
            key: DecisionGroupKey::from_sources(&[], DecisionKind::LoopChoice),
        };
        let candidate = |source_id, source_name: &str| ReplacementCandidateSummary {
            source_id,
            source_name: source_name.to_string(),
            description: String::new(),
            damage: None,
        };
        let prompt =
            |kind, candidates: Vec<ReplacementCandidateSummary>| WaitingFor::ReplacementChoice {
                player: PlayerId(1),
                candidate_count: candidates.len(),
                candidates,
                kind,
                last_applied_decides: false,
                remember_identity: None,
            };
        state.waiting_for = prompt(
            ReplacementChoiceKind::Order,
            vec![
                candidate(duo, "Fiendish Duo"),
                candidate(alchemist, "Battletide Alchemist"),
            ],
        );
        assert_eq!(
            declared_replacement(&state, Some((&template, 0))),
            Some(GameAction::ChooseReplacement { index: 1 })
        );
        state.waiting_for = prompt(
            ReplacementChoiceKind::OptionalBranch,
            vec![
                candidate(alchemist, "Battletide Alchemist"),
                candidate(alchemist, "Battletide Alchemist"),
            ],
        );
        assert_eq!(declared_replacement(&state, Some((&template, 0))), None);
    }

    /// CR 603.3d + CR 733.2a: a mandatory answer is excused only when the replay went past it to
    /// a later made item, so a two-occurrence period whose second target answer is still owed has
    /// not come round at its half-period frame.
    #[test]
    fn a_trailing_mandatory_answer_is_owed_while_one_the_replay_went_past_is_not() {
        let item = |play: bool, mandatory_answer: bool| PeriodItem {
            seat: PlayerId(0),
            action: GameAction::PassPriority,
            play: play.then_some((0, PromptClass::Priority)),
            mandatory_answer,
            next_object_id: 0,
            minted_since: 0,
            repetition_since: 0,
            cost_move: None,
            point: None,
            ordered: None,
            trigger_source: None,
            top: None,
            hidden_read: None,
            searched_library: None,
            payments: Payments::default(),
        };
        let alternating = [item(false, true), item(false, true)];
        assert!(!cycle_complete(&alternating, &[true, false]));
        assert!(cycle_complete(&alternating, &[true, true]));
        let went_past = [item(false, true), item(true, false)];
        assert!(cycle_complete(&went_past, &[false, true]));
        assert!(!cycle_complete(&went_past, &[true, false]));
    }

    /// CR 405.5 + CR 400.7: a floor keeps the entries the next frame holds unchanged, so a
    /// resolved trigger and a spell cast again at its old position are above it.
    #[test]
    fn a_floor_is_the_stack_the_next_frame_keeps_unchanged() {
        let spell_frame = |ids: &[u64], incarnation: u64| {
            let mut state = with_stack(ids);
            let mut spell = crate::game::game_object::GameObject::new(
                ObjectId(2),
                crate::types::identifiers::CardId(2),
                PlayerId(0),
                "Spell".to_string(),
                crate::types::zones::Zone::Stack,
            );
            spell.incarnation = incarnation;
            state.objects.insert(ObjectId(2), spell);
            state
        };
        let frame = spell_frame(&[1, 2, 3], 0);
        assert_eq!(
            (
                stack_floor(&frame, &spell_frame(&[1, 2, 3, 4], 0)),
                stack_floor(&frame, &spell_frame(&[1, 2, 5], 0)),
                stack_floor(&frame, &spell_frame(&[1, 2, 3], 1)),
            ),
            (3, 2, 1)
        );
    }

    /// CR 405.5 + CR 608.1: floors are measured on the frames the cover compares, which hold no
    /// spell the period cast, and a refused cycle keeps nothing for the frame it began at.
    #[test]
    fn floors_are_measured_without_the_periods_casts_and_need_a_completed_cycle() {
        let cast = ObjectId(9);
        let frame = |ids: &[u64]| {
            let mut state = with_stack(ids);
            state.objects.insert(
                cast,
                crate::game::game_object::GameObject::new(
                    cast,
                    crate::types::identifiers::CardId(9),
                    PlayerId(0),
                    "Cast".to_string(),
                    crate::types::zones::Zone::Stack,
                ),
            );
            state
        };
        let frames = [
            frame(&[9, 1]),
            frame(&[9, 1, 2]),
            frame(&[9, 1, 2, 3]),
            frame(&[9, 1, 2, 3, 4]),
        ];
        let [a, b, c, d] = &frames;
        assert_eq!(
            (
                period_floors([a, b, c], Some(d), |f| normalize_cast_frame(f, &[cast])),
                period_floors([a, b, c], None, |f| normalize_cast_frame(f, &[cast])),
            ),
            ([1, 2, 3], [1, 2, 0])
        );
    }

    /// CR 117.3d: a replay takes only the period's own passes, so neither standing pass survives
    /// into its base.
    #[test]
    fn the_replay_base_drops_standing_pass_overlays() {
        let mut frame = GameState::new_two_player(7);
        let standing = AutoPassMode::UntilTurnBoundary {
            until: TurnBoundary::MyNextTurnStart,
        };
        frame.auto_pass.insert(PlayerId(1), standing);
        frame.stack_resolution_session = Some(StackResolutionSession {
            entries: Vec::new(),
            cursor: 0,
            representatives: [PlayerId(0)].into_iter().collect(),
            verified_pass_owners: BTreeSet::new(),
            budget: StackResolutionBudget::Unlimited,
            policy: StackResolutionPolicy::Committed,
            auto_pass_overlay: StackResolutionAutoPassOverlay {
                baseline: [(PlayerId(1), standing)].into_iter().collect(),
            },
        });
        let base = replay_base(&frame, PlayerId(0));
        assert!(base.auto_pass.is_empty());
        assert!(base.stack_resolution_session.is_none());
    }

    /// P0 casts Banisher Priest beside Soul Warden with `bears` creatures on P1's battlefield,
    /// stopping at the order of the two triggers.
    fn exiler_order_prompt(bears: usize) -> GameState {
        use crate::game::scenario::GameScenario;
        use crate::types::phase::Phase;
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        scenario.add_creature_from_oracle(
            PlayerId(0),
            "Soul Warden",
            1,
            1,
            "Whenever another creature enters, you gain 1 life.",
        );
        let priest = scenario
            .add_creature_to_hand_from_oracle(
                PlayerId(0),
                "Banisher Priest",
                2,
                2,
                "When this creature enters, exile target creature an opponent controls until this creature leaves the battlefield.",
            )
            .id();
        for _ in 0..bears {
            scenario.add_creature(PlayerId(1), "Grizzly Bears", 2, 2);
        }
        let mut runner = scenario.build();
        drop(runner.cast(priest).commit());
        for _ in 0..8 {
            if matches!(runner.state().waiting_for, WaitingFor::OrderTriggers { .. }) {
                return runner.state().clone();
            }
            runner
                .act(GameAction::PassPriority)
                .expect("each player may pass priority");
        }
        panic!("no trigger order: {:?}", runner.state().waiting_for);
    }

    /// CR 603.3b + CR 601.2c: a trigger order followed, with no priority between, by a target
    /// choice is one path per order and target, the target choice read in each order's branch.
    #[test]
    fn decision_paths_run_through_consecutive_decision_prompts() {
        let prompt = exiler_order_prompt(2);
        let (key, paths) = decision_paths(&prompt, ORDER_EDGES)
            .expect("two orders and two targets fit the budget");
        assert!(matches!(key, PromptKey::Order { .. }), "{key:?}");
        assert_eq!(paths.len(), 4, "{paths:?}");
        for path in &paths {
            assert!(
                matches!(
                    path.as_slice(),
                    [
                        (PromptKey::Order { .. }, PointAnswer::Order(_)),
                        (
                            PromptKey::Choice {
                                point: ChoicePoint::AnnouncedTarget,
                                options: 2,
                                ..
                            },
                            PointAnswer::Option(GameAction::ChooseTarget { .. })
                        )
                    ]
                ),
                "{path:?}"
            );
        }
        let orders = class_orders(&point_labels(&prompt).expect("an ordering point"));
        assert_eq!(orders.len(), 2);
        for order in orders {
            let targets: Vec<&PointAnswer> = paths
                .iter()
                .filter(|path| path[0].1 == PointAnswer::Order(order.clone()))
                .map(|path| &path[1].1)
                .collect();
            assert_eq!(targets.len(), 2, "{order:?}");
            assert_ne!(targets[0], targets[1], "{order:?}");
        }
        assert_eq!(decision_paths(&prompt, 3), None);
    }

    /// CR 724.5: a controlled seat's answers are submitted by its controller, so the paths of
    /// a prompt under turn control are the uncontrolled prompt's.
    #[test]
    fn decision_paths_under_turn_control_are_the_seats_own_paths() {
        let free = exiler_order_prompt(2);
        let mut controlled = free.clone();
        controlled.turn_decision_controller = Some(PlayerId(1));
        controlled.turn_decision_control_timestamp = Some(1);
        controlled.active_full_turn_control = Some(crate::types::game_state::ActivePlayerControl {
            controller: PlayerId(1),
            timestamp: 1,
        });
        assert_eq!(controlled.waiting_for.acting_player(), Some(PlayerId(0)));
        assert_eq!(
            crate::game::turn_control::authorized_submitter(&controlled),
            Some(PlayerId(1))
        );
        let paths = |prompt: &GameState| decision_paths(prompt, ORDER_EDGES).map(|(_, p)| p);
        let free_paths = paths(&free).expect("the uncontrolled prompt has paths");
        assert_eq!(free_paths.len(), 4);
        assert_eq!(paths(&controlled), Some(free_paths));
    }

    /// CR 104.4b: a target choice offering one more creature than the start's is another point,
    /// so no cover is sought between them; the same options key the same point.
    #[test]
    fn a_target_choice_offering_another_option_is_another_point() {
        let target_key = |bears| {
            let mut prompt = exiler_order_prompt(bears);
            apply(
                &mut prompt,
                PlayerId(0),
                GameAction::OrderTriggers { order: vec![0, 1] },
            )
            .expect("P0 orders its triggers");
            decision_prompt(&prompt, ORDER_EDGES)
                .expect("the target choice is a decision point")
                .0
        };
        let two = target_key(2);
        assert!(
            matches!(
                two,
                PromptKey::Choice {
                    point: ChoicePoint::AnnouncedTarget,
                    options: 2,
                    ..
                }
            ),
            "{two:?}"
        );
        assert_eq!(target_key(2), two);
        assert_ne!(target_key(3), two);
    }

    fn debug_priority_state() -> GameState {
        let mut state = GameState::new_two_player(7);
        state.debug_mode = true;
        state.active_player = PlayerId(0);
        state.priority_player = PlayerId(0);
        state.waiting_for = WaitingFor::Priority {
            player: PlayerId(0),
        };
        state
    }

    /// A replayed play whose life gain would pass `i32::MAX` replays like any
    /// other: the total lands on the limit and the gain counts the rules amount.
    #[test]
    fn step_replays_a_life_gain_at_the_cap() {
        let mut state = debug_priority_state();
        state.players[0].life = i32::MAX - 1;
        let mut events = Vec::new();
        step(
            &mut state,
            PlayerId(0),
            GameAction::Debug(DebugAction::GainLife {
                player_id: PlayerId(0),
                amount: 2,
            }),
            OfferRefusal::IllegalReplayedPlay,
            &mut events,
        )
        .expect("the saturating gain replays");
        assert_eq!(state.players[0].life, i32::MAX);
        assert_eq!(state.players[0].life_gained_this_turn, 2);
    }

    /// A replayed play whose final player-resource edit is unrepresentable (an
    /// energy total past `u32::MAX`) carries its own refusal, so the public
    /// shortcut entry can reject the take rather than treating it as an
    /// illegal play or silently stopping the repetition.
    #[test]
    fn step_carries_an_unrepresentable_energy_change_as_its_own_refusal() {
        let mut state = debug_priority_state();
        state.players[0].energy = u32::MAX - 1;
        let mut events = Vec::new();
        let refusal = step(
            &mut state,
            PlayerId(0),
            GameAction::Debug(DebugAction::GiveEnergy {
                player_id: PlayerId(0),
                count: 2,
            }),
            OfferRefusal::IllegalReplayedPlay,
            &mut events,
        )
        .expect_err("the impossible energy gain must refuse the replay");
        assert_eq!(
            refusal,
            OfferRefusal::LifeChangeUnrepresentable {
                player: PlayerId(0)
            }
        );
    }

    /// CR 603.5 + CR 733.3: a remembered answer is its seat's optional choice; resolutions and
    /// mandatory answers attribute no seat.
    #[test]
    fn a_remembered_answer_attributes_the_span_to_its_seat() {
        let entry = |seat: PlayerId, kind: EntryKind| TraceEntry {
            seat,
            kind,
            depth: 0,
            prompt: PromptClass::Other,
            next_object_id: 0,
            pile_disclosure: None,
            top: None,
            payments: Default::default(),
        };
        let remembered = |seat| {
            entry(
                seat,
                EntryKind::Remembered {
                    asked_by: None,
                    hidden_read: None,
                },
            )
        };
        let (p0, p1) = (PlayerId(0), PlayerId(1));
        assert_eq!(
            seat_refusal(&[remembered(p1)], p0),
            Some(OfferRefusal::ForeignSeat { seat: p1 })
        );
        assert_eq!(seat_refusal(&[remembered(p0)], p0), None);
        let mandatory = entry(
            p1,
            EntryKind::Answer {
                action: GameAction::PassPriority,
                optional: AnswerOptionality::Mandatory,
                asked_by: Some(0),
                cost_move: None,
                point: None,
                ordered: None,
                trigger_source: None,
                hidden_read: None,
                searched_library: None,
            },
        );
        assert_eq!(
            seat_refusal(
                &[entry(p1, EntryKind::Resolution { node: 0 }), mandatory],
                p0
            ),
            None
        );
        let play = entry(
            p0,
            EntryKind::Play {
                action: GameAction::PassPriority,
                node: 1,
                locus: PlayLocus::Unread,
            },
        );
        assert_eq!(
            seat_refusal(&[remembered(p1), play], p0),
            Some(OfferRefusal::Fragmented {
                seats: vec![p0, p1]
            })
        );
    }

    /// CR 400.7 + CR 111.7 + CR 603.2: at each priority frame of Swarming Goblins, Worldgorger
    /// Dragon and Animate Dead while a Goblin token the d20 made is on the battlefield, the
    /// Dragon's "exile all other permanents you control" reads the token; with it excluded as the
    /// token's confiner and the d20's trigger as its writer, nothing reads the token, the Dragon's
    /// "return the exiled cards to the battlefield under their owner's control" included.
    #[test]
    fn the_confiner_is_the_only_reader_of_a_goblin_token_beside_worldgorger() {
        use crate::analysis::resource::written_member_read;
        use crate::game::functioning_abilities::active_trigger_definitions;
        use crate::game::scenario::GameScenario;
        use crate::game::scenario_db::GameScenarioDbExt;
        use crate::types::game_state::LoopDetectionMode;
        use crate::types::mana::{ManaType, ManaUnit};
        use crate::types::phase::Phase;
        use crate::types::zones::Zone;
        let db = crate::test_support::shared_card_db();
        let p0 = PlayerId(0);
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let dragon = scenario.add_real_card(p0, "Worldgorger Dragon", Zone::Graveyard, db);
        let animate = scenario.add_real_card(p0, "Animate Dead", Zone::Hand, db);
        let goblins = scenario.add_real_card(p0, "Swarming Goblins", Zone::Battlefield, db);
        scenario.with_mana_pool(
            p0,
            vec![ManaUnit::new(ManaType::Black, ObjectId(0), false, vec![]); 2],
        );
        let mut runner = scenario.build();
        runner.state_mut().loop_detection = LoopDetectionMode::Off;
        drop(runner.cast(animate).target_object(dragon).commit());
        let triggers = |state: &GameState, id: ObjectId| {
            active_trigger_definitions(state, &state.objects[&id])
                .map(|active| (active.definition_ref, active.definition.destination))
                .collect::<Vec<_>>()
        };
        let mut frames = Vec::new();
        for _ in 0..200 {
            let state = runner.state();
            let tokens: Vec<ObjectId> = state
                .battlefield
                .iter()
                .copied()
                .filter(|id| state.objects[id].is_token)
                .collect();
            if matches!(state.waiting_for, WaitingFor::Priority { .. }) && !tokens.is_empty() {
                frames.push((state.clone(), tokens));
            }
            if frames
                .iter()
                .any(|(frame, _)| frame.objects[&dragon].zone == Zone::Battlefield)
            {
                break;
            }
            // Animate Dead's trigger goes on the stack first and resolves last.
            let action = match &state.waiting_for {
                WaitingFor::OrderTriggers { triggers, .. } => {
                    let mut order: Vec<usize> = (0..triggers.len()).collect();
                    order.sort_by_key(|&index| triggers[index].source_id != animate);
                    GameAction::OrderTriggers { order }
                }
                _ => GameAction::PassPriority,
            };
            runner
                .act(action)
                .expect("the loop's every action is legal");
        }
        let (on_battlefield, _) = frames
            .iter()
            .find(|(frame, _)| frame.objects[&dragon].zone == Zone::Battlefield)
            .expect("reach: the Dragon returns while the tokens are on the battlefield");
        let dragon_triggers = triggers(on_battlefield, dragon);
        let confiner = dragon_triggers
            .iter()
            .find(|(_, destination)| *destination == Some(Zone::Battlefield))
            .map(|(id, _)| id.clone())
            .expect("reach: the Dragon's enters trigger functions");
        assert_eq!(
            dragon_triggers.len(),
            2,
            "reach: its leaves trigger functions too"
        );
        let writer = triggers(on_battlefield, goblins)
            .first()
            .map(|(id, _)| id.clone())
            .expect("reach: the d20's trigger functions");
        for (frame, tokens) in &frames {
            for &token in tokens {
                assert!(!written_member_read(
                    frame,
                    token,
                    &[writer.clone(), confiner.clone()]
                ));
                assert_eq!(
                    written_member_read(frame, token, std::slice::from_ref(&writer)),
                    frame.objects[&dragon].zone == Zone::Battlefield
                );
            }
        }
    }

    /// CR 733.2a + CR 401.2: a stamped answer binds to its asking entry at priority and refuses
    /// only once that entry's resolution is past it, at the next beat or at that resolution's own
    /// prompt; an unstamped, made or foreign answer never refuses.
    #[test]
    fn a_hidden_ask_refuses_only_once_its_asking_resolution_is_past_the_answer() {
        use crate::game::scenario::GameScenario;
        use crate::game::scenario_db::GameScenarioDbExt;
        use crate::types::phase::Phase;
        use crate::types::zones::Zone;
        let db = crate::test_support::shared_card_db();
        let (p0, p1) = (PlayerId(0), PlayerId(1));
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        scenario.add_real_card(p0, "Earthcraft", Zone::Battlefield, db);
        let chulane = scenario.add_real_card(p0, "Chulane, Teller of Tales", Zone::Battlefield, db);
        let island = scenario.add_real_card(p0, "Island", Zone::Battlefield, db);
        let drake = scenario.add_real_card(p0, "Shrieking Drake", Zone::Hand, db);
        for seat in [p0, p1] {
            for _ in 0..5 {
                scenario.add_real_card(seat, "Island", Zone::Library, db);
            }
        }
        let mut runner = scenario.build();
        let tap = runner.state().objects[&island]
            .abilities
            .iter()
            .position(crate::game::mana_abilities::is_mana_ability)
            .expect("an Island has a mana ability");
        for action in [
            GameAction::ActivateAbility {
                source_id: island,
                ability_index: tap,
                payment_mode: crate::types::game_state::CastPaymentMode::Auto,
            },
            GameAction::CastSpell {
                object_id: drake,
                card_id: runner.state().objects[&drake].card_id,
                targets: vec![],
                payment_mode: crate::types::game_state::CastPaymentMode::Auto,
            },
        ] {
            runner.act(action).expect("P0 casts the Drake for {U}");
        }
        let s1 = runner.state().clone();
        let trigger = s1
            .stack
            .back()
            .expect("reach: Chulane's trigger is on top")
            .id;
        assert_eq!(s1.stack.back().map(|top| top.source_id), Some(chulane));
        assert!(matches!(s1.waiting_for, WaitingFor::Priority { player } if player == p0));
        for _ in 0..2 {
            runner
                .act(GameAction::PassPriority)
                .expect("both seats pass");
        }
        let s2 = runner.state().clone();
        assert_eq!(
            s2.resolving_stack_entry.as_ref().map(|entry| entry.id),
            Some(trigger),
            "reach: Chulane's land drop is asked while its trigger resolves"
        );
        assert_eq!(s2.waiting_for.acting_player(), Some(p0));
        runner
            .act(GameAction::DecideOptionalEffect { accept: false })
            .expect("P0 declines the land drop");
        let s3 = runner.state().clone();
        assert!(matches!(s3.waiting_for, WaitingFor::Priority { player } if player == p0));
        assert!(
            s3.resolving_stack_entry.is_none() && !s3.stack.iter().any(|e| e.id == trigger),
            "reach: the trigger resolved"
        );

        let next = s1.next_object_id;
        let answer = |hidden_read: Option<ObjectId>| PeriodItem {
            seat: p0,
            action: GameAction::DecideOptionalEffect { accept: true },
            play: None,
            mandatory_answer: false,
            next_object_id: next,
            minted_since: next,
            repetition_since: next,
            cost_move: None,
            point: None,
            ordered: None,
            trigger_source: None,
            top: None,
            hidden_read,
            searched_library: None,
            payments: Payments::default(),
        };
        let read = |source: ObjectId| StandingRead {
            source,
            next_object_id: next,
            minted_since: next,
            repetition_since: next,
        };
        let refusal = Err(OfferRefusal::UnpredictableOutcome {
            source: OutcomeSource::HiddenCard,
        });
        let stamped = [answer(Some(chulane))];
        let bound = |items: &[PeriodItem], standing: &[StandingRead]| {
            let mut ask = HiddenAsk { bound: None };
            assert_eq!(ask.observe(&s1, items, &[false], standing), Ok(()));
            ask
        };

        let mut ask = bound(&stamped, &[]);
        assert_eq!(ask.bound, Some((trigger, Bound::Answer(0))));
        assert!(ask.refuses_at_prompt(&s2, &[false]));
        assert_eq!(ask.observe(&s2, &stamped, &[false], &[]), Ok(()));
        assert_eq!(ask.observe(&s3, &stamped, &[false], &[]), refusal);

        let mut made = bound(&stamped, &[]);
        assert_eq!(made.observe(&s3, &stamped, &[true], &[]), Ok(()));
        assert_eq!(made.bound, None);

        assert_eq!(bound(&[answer(None)], &[]).bound, None);

        let standing = [read(chulane)];
        let mut ask = bound(&[answer(None)], &standing);
        assert_eq!(ask.bound, Some((trigger, Bound::Standing)));
        assert!(!ask.refuses_at_prompt(&s2, &[false]));
        assert_eq!(
            ask.observe(&s2, &[answer(None)], &[false], &standing),
            Ok(())
        );
        assert_eq!(
            ask.observe(&s3, &[answer(None)], &[false], &standing),
            refusal
        );

        assert_eq!(bound(&[answer(None)], &[read(drake)]).bound, None);
    }

    /// CR 514.1 + CR 800.4a: P0 holding eight Islands at its cleanup must discard one it has
    /// drawn, so a cycle stopped there is not performed; the same cycle with P0 gone from the game
    /// was. Neither is P1's end, and neither is P0's own main phase before it.
    #[test]
    fn a_cycle_stopped_at_its_holders_cleanup_is_unperformed_and_one_its_holder_left_is_performed()
    {
        use crate::game::scenario::GameScenario;
        use crate::game::scenario_db::GameScenarioDbExt;
        use crate::types::phase::Phase;
        use crate::types::zones::Zone;
        let db = crate::test_support::shared_card_db();
        let (p0, p1) = (PlayerId(0), PlayerId(1));
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        for _ in 0..8 {
            scenario.add_real_card(p0, "Island", Zone::Hand, db);
        }
        let mut runner = scenario.build();
        let main = runner.state();
        assert_eq!(
            stopped(main, p0, &seats(main), OfferRefusal::NoRecurrence),
            CycleEnd::Refused(OfferRefusal::NoRecurrence)
        );
        for _ in 0..40 {
            if matches!(
                runner.state().waiting_for,
                WaitingFor::DiscardToHandSize { .. }
            ) {
                break;
            }
            runner
                .act(GameAction::PassPriority)
                .expect("each player may pass priority");
        }
        let cleanup = runner.state().clone();
        assert!(
            matches!(cleanup.waiting_for, WaitingFor::DiscardToHandSize { player, count: 1, .. } if player == p0),
            "reach: {:?}",
            cleanup.waiting_for
        );
        let started = seats(&cleanup);
        let at_cleanup = stopped(&cleanup, p0, &started, OfferRefusal::NoRecurrence);
        assert_eq!(
            at_cleanup,
            CycleEnd::HolderCleanup(OfferRefusal::NoRecurrence)
        );
        assert!(!at_cleanup.performed());
        assert_eq!(
            stopped(&cleanup, p1, &started, OfferRefusal::NoRecurrence),
            CycleEnd::Refused(OfferRefusal::NoRecurrence)
        );
        let mut left = cleanup.clone();
        crate::game::elimination::eliminate_player(
            &mut left,
            p0,
            LossReason::Conceded,
            &mut Vec::new(),
        );
        let holder_left = stopped(&left, p0, &started, OfferRefusal::NoRecurrence);
        assert_eq!(
            holder_left,
            CycleEnd::HolderLeft(OfferRefusal::NoRecurrence)
        );
        assert!(holder_left.performed());
    }

    fn reveal_prompt(
        cards: Vec<ObjectId>,
        cardinality: crate::types::ability::ObjectSelectionCardinality,
    ) -> GameState {
        let mut state = GameState::new_two_player(7);
        state.waiting_for = WaitingFor::RevealChoice {
            player: PlayerId(0),
            cards,
            filter: crate::types::ability::TargetFilter::Any,
            optional: false,
            decline_runs_continuation: false,
            library_arranger: None,
            cardinality,
            purpose: crate::types::game_state::RevealChoicePurpose::PickFromRevealed,
            pending_mana_ability: None,
        };
        state
    }

    /// CR 608.2d: ordering a fixed pair still offers two answers.
    #[test]
    fn ordered_reveal_requires_budget_for_both_permutations() {
        let (a, b) = (ObjectId(11), ObjectId(12));
        let mut state = reveal_prompt(vec![a, b], ObjectSelectionCardinality::Exactly { count: 2 });
        assert!(state.waiting_for.is_forced_one_option_choice());
        assert_eq!(state.waiting_for.option_point(), None);
        let WaitingFor::RevealChoice {
            library_arranger, ..
        } = &mut state.waiting_for
        else {
            unreachable!()
        };
        *library_arranger = Some(PlayerId(0));
        assert_eq!(
            state.waiting_for.option_point(),
            Some(ChoicePoint::ResolutionSet)
        );
        assert_eq!(choice_options(&state, 1), None);
        assert_eq!(
            choice_options(&state, 2),
            Some(vec![
                GameAction::SelectCards { cards: vec![a, b] },
                GameAction::SelectCards { cards: vec![b, a] },
            ])
        );
    }

    /// CR 107.1c + CR 608.2d: one eligible card under "any number" has TWO legal answers — the
    /// empty selection and the singleton — so it is a decision point whose domain is {∅, {a}},
    /// never a forced single option. Exact-one keeps its one-answer-per-card domain.
    #[test]
    fn an_any_number_reveal_offers_every_subset_as_its_options() {
        use crate::types::ability::ObjectSelectionCardinality as Card;
        let select = |cards: Vec<ObjectId>| GameAction::SelectCards { cards };
        let (a, b) = (ObjectId(11), ObjectId(12));

        let one = reveal_prompt(vec![a], Card::AnyNumber);
        assert!(!one.waiting_for.is_forced_one_option_choice());
        assert_eq!(
            one.waiting_for.option_point(),
            Some(ChoicePoint::ResolutionSet)
        );
        assert_eq!(
            choice_options(&one, ORDER_EDGES),
            Some(vec![select(vec![]), select(vec![a])])
        );

        let two = reveal_prompt(vec![a, b], Card::AnyNumber);
        assert_eq!(
            choice_options(&two, ORDER_EDGES),
            Some(vec![
                select(vec![]),
                select(vec![a]),
                select(vec![b]),
                select(vec![a, b]),
            ])
        );

        // Exact-one behavior is unchanged: a lone card is forced, several are one answer each.
        let forced = reveal_prompt(vec![a], Card::SINGLE);
        assert!(forced.waiting_for.is_forced_one_option_choice());
        assert_eq!(forced.waiting_for.option_point(), None);
        let pick = reveal_prompt(vec![a, b], Card::SINGLE);
        assert_eq!(
            choice_options(&pick, ORDER_EDGES),
            Some(vec![select(vec![a]), select(vec![b])])
        );
    }

    /// CR 104.4b: a subset domain past the proof's bound is declined, never enumerated.
    #[test]
    fn an_any_number_reveal_past_the_bound_declines_the_proof() {
        use crate::types::ability::ObjectSelectionCardinality as Card;
        let cards: Vec<ObjectId> = (1..=5).map(ObjectId).collect();
        let prompt = reveal_prompt(cards.clone(), Card::AnyNumber);
        // 2^5 = 32 selections exceed the 25-edge bound.
        assert_eq!(choice_options(&prompt, ORDER_EDGES), None);
        let wide = reveal_prompt((1..=40).map(ObjectId).collect(), Card::AnyNumber);
        assert_eq!(choice_options(&wide, usize::MAX), None);
    }

    /// CR 733.2a: two offers differing only in a recorded declaration are one position outside
    /// the comparator's scope and differ under it, as their renderings do. Marauding Raptor's and
    /// Polyraptor's mandatory loop ("Whenever another creature you control enters, this creature
    /// deals 2 damage to it. ..."; "Enrage — Whenever this creature is dealt damage, create a token
    /// that's a copy of this creature.") is offered once Shock deals the first damage, with
    /// P1's Prodigal Sorcerer as the out (CR 733.5).
    #[test]
    fn an_offer_differs_in_its_answer_receipts_under_the_comparator() {
        use crate::analysis::repetition_delta::{
            rendered_eq, repetition_state_diff, repetition_states_equal,
        };
        use crate::game::scenario::{GameScenario, P0, P1};
        use crate::game::scenario_db::GameScenarioDbExt;
        use crate::types::game_state::LoopDetectionMode;
        use crate::types::mana::{ManaType, ManaUnit};
        use crate::types::phase::Phase;
        use crate::types::zones::Zone;

        let db = crate::test_support::shared_card_db();
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        scenario.add_real_card(P0, "Marauding Raptor", Zone::Battlefield, db);
        let polyraptor = scenario.add_real_card(P0, "Polyraptor", Zone::Battlefield, db);
        scenario.add_real_card(P1, "Prodigal Sorcerer", Zone::Battlefield, db);
        let shock = scenario.add_real_card(P0, "Shock", Zone::Hand, db);
        scenario.with_mana_pool(
            P0,
            vec![ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![])],
        );
        let mut runner = scenario.build();
        runner.state_mut().loop_detection = LoopDetectionMode::Interactive;
        drop(runner.cast(shock).target_object(polyraptor).commit());
        for _ in 0..80 {
            if !matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
                break;
            }
            runner.act(GameAction::PassPriority).expect("pass priority");
        }
        let offer = runner.state().clone();
        assert_eq!(offer.waiting_for.variant_name(), "LoopShortcut");
        let mut declared = offer.clone();
        let revision = declared.state_revision;
        crate::game::engine::answer_receipts(&mut declared.waiting_for)
            .expect("the offer holds receipts")
            .record_declared(
                revision,
                PerformedReach {
                    decisions: Vec::new(),
                    reach: 0,
                    ending: None,
                    departures: Vec::new(),
                },
            );
        assert_eq!(offer.waiting_for, declared.waiting_for);
        assert!(!rendered_eq(&offer.waiting_for, &declared.waiting_for));
        assert!(!repetition_states_equal(&offer, &declared));
        assert_eq!(
            repetition_state_diff(&offer, &declared)
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>(),
            ["waiting_for"]
        );
    }

    /// CR 733.2a: a saved period that says nothing of its count reads as one the ask reached, and
    /// an unreached one is kept.
    #[test]
    fn a_saved_period_without_its_suggestion_reads_as_reached() {
        let read = |period: &serde_json::Value| -> ConfirmedPeriod {
            serde_json::from_value(period.clone()).expect("the period loads")
        };
        let unreached = ConfirmedPeriod {
            suggested: SuggestedCount::Unreached,
            ..ConfirmedPeriod::default()
        };
        let mut saved = serde_json::to_value(&unreached).expect("the period saves");
        assert_eq!(read(&saved), unreached);
        let fields = saved.as_object_mut().expect("a record");
        assert!(fields.remove("suggested").is_some(), "reach: it was saved");
        assert_eq!(read(&saved).suggested, SuggestedCount::Reached);
    }

    /// Every recorded declaration charges at least one repetition, so a window retains at most
    /// `MAX_SHORTCUT_CYCLES` declarations before its budget refuses the next.
    #[test]
    fn reach_zero_declarations_spend_the_budget_at_the_cap() {
        use crate::game::engine::MAX_SHORTCUT_CYCLES;
        let unreached = PerformedReach {
            decisions: Vec::new(),
            reach: 0,
            ending: None,
            departures: Vec::new(),
        };
        let mut receipts = AnswerReceipts::default();
        for _ in 1..MAX_SHORTCUT_CYCLES {
            receipts.record_declared(7, unreached.clone());
        }
        assert!(!receipts.declare_budget_spent());
        receipts.record_declared(7, unreached);
        assert!(receipts.declare_budget_spent());
        receipts.at_mut(8);
        assert!(receipts.declare_budget_spent());
    }

    /// CR 614.1a + CR 201.2a: a crossing explains a repetition difference only through an
    /// in-class count; a distinct-name count crossing between the repetitions does not.
    #[test]
    fn crossing_explains_reads_in_class_conditions_only() {
        use crate::game::scenario::{GameScenario, P0};
        const NECROBLOOM: &str = "Landfall — Whenever a land you control enters, create a 0/1 green Plant creature token. If you control seven or more lands with different names, create a 2/2 black Zombie creature token instead.\nLand cards in your graveyard have dredge 2. (You may return a land card from your graveyard to your hand and mill two cards instead of drawing a card.)";
        const SCUTE: &str = "Landfall — Whenever a land you control enters, create a 1/1 green Insect creature token. If you control six or more lands, create a token that's a copy of this creature instead.";
        let frame = |name: &str, text: &str, power: i32, toughness: i32, lands: &[&str]| {
            let mut scenario = GameScenario::new();
            scenario.add_creature_from_oracle(P0, name, power, toughness, text);
            for land in lands {
                scenario.add_land(P0, land);
            }
            scenario.build().state().clone()
        };
        let names = [
            "Land A", "Land B", "Land C", "Land D", "Land E", "Land F", "Land G",
        ];
        let six = frame("The Necrobloom", NECROBLOOM, 2, 7, &names[..6]);
        let seven = frame("The Necrobloom", NECROBLOOM, 2, 7, &names);
        let answers = |state: &GameState| -> Vec<Option<bool>> {
            crate::analysis::resource::functioning_comparators(
                state,
                crate::game::ability_scan::DefinitionPart::Whole,
            )
            .iter()
            .map(|record| {
                let crate::game::ability_scan::ComparatorRead::Stated(read) = &record.read else {
                    return None;
                };
                record
                    .sides(state)
                    .map(|(lhs, rhs)| read.comparator.evaluate(lhs, rhs))
            })
            .collect()
        };
        assert_eq!(
            (answers(&six), answers(&seven)),
            (vec![Some(false)], vec![Some(true)]),
            "reach: the Necrobloom's distinct-name read crosses"
        );
        assert!(!crossing_explains(&[six], &[seven]));

        let five = frame("Scute Swarm", SCUTE, 1, 1, &names[..5]);
        let six = frame("Scute Swarm", SCUTE, 1, 1, &names[..6]);
        assert!(crossing_explains(&[five], &[six]));
    }

    /// A read is paired with its own source's read of the same condition wherever that sits, else
    /// with the first read of that condition on another source, and with nothing where the
    /// condition, its controller or its scoped player differs.
    #[test]
    fn same_conditions_prefers_the_same_source_then_the_first_other() {
        let read = |source: u64, threshold: i32| FunctioningComparator {
            source: ObjectId(source),
            controller: PlayerId(0),
            scoped: None,
            read: ComparatorRead::Stated(ConditionComparator {
                lhs: QuantityExpr::Fixed { value: 0 },
                comparator: Comparator::GE,
                rhs: QuantityExpr::Fixed { value: threshold },
                scope: ReadScope::Source,
            }),
        };
        let of = |controller: u8, scoped: Option<u8>, read: FunctioningComparator| {
            FunctioningComparator {
                controller: PlayerId(controller),
                scoped: scoped.map(PlayerId),
                ..read
            }
        };
        let later = [
            read(1, 6),
            read(2, 7),
            read(2, 6),
            read(2, 6),
            read(3, 7),
            of(1, None, read(4, 8)),
            of(0, Some(1), read(5, 6)),
        ];
        // (earlier read, index of the `later` read it pairs with)
        let rows = [
            (read(1, 6), Some(0)),
            // Its own source's read, behind another source's, and the first of two there.
            (read(2, 6), Some(2)),
            (read(2, 6), Some(2)),
            (read(3, 7), Some(4)),
            // Its source is gone, or stays without the condition: the first on another source.
            (read(9, 6), Some(0)),
            (read(9, 7), Some(1)),
            (read(3, 6), Some(0)),
            (of(0, Some(1), read(9, 6)), Some(6)),
            // No read of `later` has the condition for the same players.
            (read(1, 9), None),
            (read(4, 8), None),
            (of(0, Some(0), read(5, 6)), None),
        ];
        let earlier: Vec<FunctioningComparator> =
            rows.iter().map(|(read, _)| read.clone()).collect();
        let paired: Vec<(usize, usize)> = same_conditions(&earlier, &later)
            .map(|(read, other)| {
                let at = |reads: &[FunctioningComparator], read| {
                    reads
                        .iter()
                        .position(|held| std::ptr::eq(held, read))
                        .expect("a pair borrows from the slices")
                };
                (at(&earlier, read), at(&later, other))
            })
            .collect();
        let expected: Vec<(usize, usize)> = rows
            .iter()
            .enumerate()
            .filter_map(|(at, (_, other))| other.map(|other| (at, other)))
            .collect();
        assert_eq!(paired, expected);
    }

    /// CR 702.122c: crew payments record crewed-by pairs in this turn's crew ledger, so its count changes within a turn.
    #[test]
    fn in_class_reads_crew_history_count_on_both_sides() {
        use crate::types::ability::{CrewRelation, QuantityRef};

        for relation in [CrewRelation::CrewedSource, CrewRelation::CrewedBySource] {
            assert!(in_class(&QuantityRef::CrewHistoryCount { relation }));
        }
    }

    /// CR 500.1 + CR 514.2 + CR 603.4: `DamageDealtThisTurn` is in-class only for
    /// `TurnWindow::ThisTurn` (Wall of Resistance on the battlefield), not for
    /// `TurnWindow::LastTurn` (Command the Stage in the graveyard, whose last-turn snapshot is
    /// fixed at cleanup and cannot step across within-turn repetitions).
    #[test]
    fn in_class_reads_damage_dealt_this_turn_but_excludes_last_turn() {
        use crate::game::ability_scan::{ComparatorRead, ConditionComparator};
        use crate::game::scenario::{GameScenario, P0};
        use crate::types::ability::{QuantityExpr, QuantityRef, TurnWindow};

        const COMMAND_THE_STAGE: &str = "Create a 2/2 colorless Wizard Soldier creature token named Cadet, then put a +1/+1 counter on each other Wizard token you control.\nAt the beginning of each upkeep, if an opponent was dealt noncombat damage last turn, return this card from your graveyard to your hand.";
        const WALL_OF_RESISTANCE: &str = "Defender (This creature can't attack.)\nFlying\nAt the beginning of each end step, if this creature was dealt damage this turn, put a +0/+1 counter on it.";

        let mut command_scenario = GameScenario::new();
        command_scenario
            .add_spell_to_graveyard(P0, "Command the Stage", false)
            .from_oracle_text(COMMAND_THE_STAGE);
        let command_state = command_scenario.build().state().clone();

        let command_comparators = crate::analysis::resource::functioning_comparators(
            &command_state,
            crate::game::ability_scan::DefinitionPart::Whole,
        );
        let last_turn_qty = command_comparators
            .iter()
            .find_map(|record| match &record.read {
                ComparatorRead::Stated(ConditionComparator {
                    lhs:
                        QuantityExpr::Ref {
                            qty: qty @ QuantityRef::DamageDealtThisTurn { window, .. },
                        },
                    rhs: QuantityExpr::Fixed { .. },
                    ..
                }) if *window == TurnWindow::LastTurn => Some(qty),
                ComparatorRead::Stated(_) | ComparatorRead::Unstated => None,
            })
            .expect(
                "reach: Command the Stage in the graveyard must surface a DamageDealtThisTurn(LastTurn) comparator",
            );
        assert!(
            !in_class(last_turn_qty),
            "DamageDealtThisTurn with TurnWindow::LastTurn must not be in_class"
        );
        assert!(
            in_class_reads(std::iter::once(&command_state)).is_empty(),
            "in_class_reads must exclude Command the Stage's LastTurn damage-history comparator"
        );

        let mut wall_scenario = GameScenario::new();
        wall_scenario.add_creature_from_oracle(P0, "Wall of Resistance", 0, 3, WALL_OF_RESISTANCE);
        let wall_state = wall_scenario.build().state().clone();

        let wall_comparators = crate::analysis::resource::functioning_comparators(
            &wall_state,
            crate::game::ability_scan::DefinitionPart::Whole,
        );
        let this_turn_qty = wall_comparators
            .iter()
            .find_map(|record| match &record.read {
                ComparatorRead::Stated(ConditionComparator {
                    lhs:
                        QuantityExpr::Ref {
                            qty: qty @ QuantityRef::DamageDealtThisTurn { window, .. },
                        },
                    rhs: QuantityExpr::Fixed { .. },
                    ..
                }) if *window == TurnWindow::ThisTurn => Some(qty),
                ComparatorRead::Stated(_) | ComparatorRead::Unstated => None,
            })
            .expect(
                "reach: Wall of Resistance on the battlefield must surface a DamageDealtThisTurn(ThisTurn) comparator",
            );
        assert!(
            in_class(this_turn_qty),
            "DamageDealtThisTurn with TurnWindow::ThisTurn must be in_class"
        );
        let wall_in_class = in_class_reads(std::iter::once(&wall_state));
        assert!(
            wall_in_class.iter().any(|record| matches!(
                &record.read,
                ComparatorRead::Stated(ConditionComparator {
                    lhs: QuantityExpr::Ref {
                        qty: QuantityRef::DamageDealtThisTurn {
                            window: TurnWindow::ThisTurn,
                            ..
                        }
                    },
                    rhs: QuantityExpr::Fixed { .. },
                    ..
                })
            )),
            "in_class_reads must include Wall of Resistance's ThisTurn damage-history comparator"
        );
    }

    /// CR 608.2c: a spell waiting on the stack reads its own conditions — Dispatch's
    /// "Metalcraft — If you control three or more artifacts" crosses between two Sol Rings and
    /// three, though no permanent reads the count.
    #[test]
    fn crossing_explains_reads_a_spell_on_the_stack() {
        use crate::game::scenario::{GameScenario, P0, P1};
        use crate::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
        const DISPATCH: &str = "Tap target creature.\nMetalcraft — If you control three or more artifacts, exile that creature.";
        let frame = |artifacts: usize| {
            let mut scenario = GameScenario::new();
            scenario.at_phase(crate::types::phase::Phase::PreCombatMain);
            let bear = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
            let mut builder =
                scenario.add_spell_to_hand_from_oracle(P0, "Dispatch", true, DISPATCH);
            builder.with_mana_cost(ManaCost::Cost {
                generic: 0,
                shards: vec![ManaCostShard::White],
            });
            let dispatch = builder.id();
            for _ in 0..artifacts {
                scenario.add_artifact_from_oracle(P0, "Sol Ring", "{T}: Add {C}{C}.");
            }
            scenario.with_mana_pool(
                P0,
                vec![ManaUnit::new(ManaType::White, dispatch, false, vec![])],
            );
            let mut runner = scenario.build();
            runner.cast(dispatch).target_object(bear).commit();
            runner.state().clone()
        };
        let (two, three) = (frame(2), frame(3));
        assert_eq!(three.stack.len(), 1, "reach: Dispatch waits on the stack");
        assert!(crate::analysis::resource::functioning_comparators(
            &three,
            crate::game::ability_scan::DefinitionPart::Whole
        )
        .is_empty());
        assert!(crossing_explains(&[two], &[three]));
    }

    fn frontier_at(place: u32) -> std::sync::Arc<RunFrontier> {
        std::sync::Arc::new(RunFrontier {
            state: GameState::new_two_player(7),
            related: Vec::new(),
            payments: None,
            first_reanswer: None,
            place,
            take: None,
        })
    }

    /// The run of `seat` P1 with `verdicts` decided, the stretches `(from, to)` and `next`.
    fn run_with(verdicts: &[(u32, bool)], stretches: &[(u32, u32)], next: RunNext) -> ShortenRun {
        ShortenRun {
            seat: PlayerId(1),
            refused: verdicts.iter().copied().collect(),
            stretches: stretches
                .iter()
                .map(|&(from, to)| Stretch {
                    to,
                    start: frontier_at(from),
                })
                .collect(),
            next,
        }
    }

    /// CR 733.2b + CR 733.2c: a place inside an applied stretch below a stopped run is reached by
    /// the take, so it is decided from the stretch's start, not admitted; a place past the stop is
    /// never reached, so it is admitted.
    #[test]
    fn a_shorten_run_reads_its_stretches_before_its_stop() {
        let verdicts = [(0, true), (1, true), (2, true), (6, true)];
        let stopped = run_with(&verdicts, &[(2, 6)], RunNext::Stopped);
        assert_eq!(stopped.refused_at(4), None);
        assert!(matches!(stopped.resume(4), Resume::Stretch(stretch) if stretch.start.place == 2));
        assert_eq!(stopped.refused_at(7), Some(false));
        assert_eq!(stopped.refused_at(6), Some(true));
        let live = run_with(&verdicts, &[(2, 6)], RunNext::From(frontier_at(6)));
        assert_eq!(live.refused_at(9), None);
        assert!(matches!(live.resume(9), Resume::Frontier(frontier) if frontier.place == 6));
    }

    /// CR 733.2c: no verdict or stretch at or past the first repetition a take does not commit is
    /// kept.
    #[test]
    fn a_shorten_run_keeps_nothing_past_its_reach() {
        let verdicts: Vec<(u32, bool)> = (0..=9).map(|place| (place, true)).collect();
        let mut run = run_with(&verdicts, &[(2, 6), (6, 9)], RunNext::Stopped);
        run.keep_below(8);
        assert_eq!(
            run.refused.keys().copied().collect::<Vec<_>>(),
            (0..=7).collect::<Vec<_>>()
        );
        assert_eq!(
            run.stretches
                .iter()
                .map(|stretch| (stretch.start.place, stretch.to))
                .collect::<Vec<_>>(),
            [(2, 6)]
        );
    }

    /// CR 603.3b: only a performed repetition grows the run's order memory, so a stretch begun
    /// where one order was applied resumes with that order alone.
    #[test]
    fn a_stretch_keeps_the_order_memory_of_its_start() {
        use crate::types::ability::{Effect, QuantityExpr, ResolvedAbility, TargetFilter};
        let state = GameState::new_two_player(7);
        let key = |id: u64| -> OrderKey {
            let ability = ResolvedAbility::new(
                Effect::GainLife {
                    amount: QuantityExpr::Fixed { value: 1 },
                    player: TargetFilter::Controller,
                },
                vec![],
                ObjectId(id),
                PlayerId(0),
            );
            ((ObjectId(id), Box::new(ability)), 0)
        };
        let orders = vec![vec![key(1)], vec![key(2)], vec![key(3)]];
        let run = TakeRun(FrameEnd::of(
            &state,
            PlayerId(0),
            PeriodReach::InStep,
            state.stack.len(),
        ));
        *run.0.related.borrow_mut() = orders.clone();
        assert_eq!(run.related_prefix(1), orders[..1].to_vec());
        assert_eq!(run.related_prefix(3), orders);
    }

    /// CR 733.2c: a run's frontier is a take only from the frame its one performance began on,
    /// compared as positions are: the order of P1's hand is theirs to arrange (CR 402.3), and a
    /// tapped permanent leaves the object count as it was.
    #[test]
    fn a_run_is_taken_only_from_its_own_start_frame() {
        use crate::game::scenario::GameScenario;
        use crate::types::mana::ManaColor;
        let mut scenario = GameScenario::new();
        let forest = scenario.add_basic_land(PlayerId(0), ManaColor::Green);
        scenario.add_land_to_hand(PlayerId(1), "Forest");
        scenario.add_land_to_hand(PlayerId(1), "Mountain");
        let start = scenario.build().state().clone();
        let mut reordered = start.clone();
        let hand = &mut reordered.players[1].hand;
        assert_eq!(hand.len(), 2, "reach: P1 holds two cards to reorder");
        hand.swap(0, 1);
        let mut tapped = start.clone();
        let land = tapped.objects.get_mut(&forest).expect("the Forest");
        land.tapped = !land.tapped;
        assert_eq!(
            tapped, start,
            "reach: `PartialEq` alone does not see the tap"
        );

        let mut end = start.clone();
        end.turn_number += 1;
        let record = vec![GameEvent::ShortcutRepetition {
            controller: PlayerId(0),
            repetition: 1,
            stop: None,
        }];
        let adoptable = |take: Option<(GameState, Vec<GameEvent>)>| {
            run_with(
                &[],
                &[],
                RunNext::From(std::sync::Arc::new(RunFrontier {
                    state: end.clone(),
                    related: Vec::new(),
                    payments: None,
                    first_reanswer: None,
                    place: 11,
                    take,
                })),
            )
        };
        let run = adoptable(Some((start.clone(), record.clone())));
        let (state, events) = run
            .take_to(11, &start)
            .expect("the run's own frame is taken");
        assert_eq!(state.turn_number, end.turn_number);
        assert_eq!(events, record.as_slice());
        assert!(run.take_to(11, &reordered).is_none());
        assert!(run.take_to(11, &tapped).is_none());
        assert!(run.take_to(10, &start).is_none());
        assert!(adoptable(None).take_to(11, &start).is_none());
    }

    /// CR 603.5 + CR 115.1 + CR 608.2d + CR 706.2: an outcome names a choice through an optional
    /// keyed execute, a keyed execute's target, or a drawing branch's target or chosen object; a
    /// branch that names one opens it on each of its naturals, and on every natural under a
    /// modifier.
    #[test]
    fn an_outcome_names_a_choice_through_a_keyed_trigger_or_a_drawing_branch() {
        use crate::types::ability::{CoinFlipResult, DieResultFilter, TriggerDefinition};
        use crate::types::TriggerMode;
        let db = crate::test_support::shared_card_db();
        let face = |name: &str| {
            db.get_face_by_name(name)
                .unwrap_or_else(|| panic!("{name} is in the fixture"))
        };
        let keyed = |name: &str, pick: &dyn Fn(&TriggerDefinition) -> bool| {
            let def = (face(name).triggers.iter())
                .find(|def| pick(def))
                .unwrap_or_else(|| panic!("{name} has the trigger"));
            let resolved = def.execute.as_deref().map(|execute| {
                crate::game::ability_utils::build_resolved_from_def(
                    execute,
                    ObjectId(1),
                    PlayerId(0),
                )
            });
            (
                keyed_names_choice(def, ObjectId(1), PlayerId(0)),
                resolved.as_ref().is_some_and(|resolved| resolved.optional),
                resolved,
            )
        };
        let rolls = |face: u8| move |def: &TriggerDefinition| matches!(&def.die_result, Some(DieResultFilter::Exact(f)) if f == &[face]);
        let flips = |result| move |def: &TriggerDefinition| def.coin_flip_result == Some(result);
        let target = |resolved: &Option<crate::types::ability::ResolvedAbility>| {
            resolved.as_ref().is_some_and(|resolved| {
                crate::game::ability_utils::find_first_target_filter_in_chain(resolved).is_some()
            })
        };
        // An optional keyed execute (CR 603.5).
        let (named, optional, _) = keyed("Dee Kay, Finder of the Lost", &rolls(4));
        assert!(named && optional, "Dee Kay 4");
        let (named, optional, _) = keyed("Goblin Blastronauts", &rolls(6));
        assert!(named && optional, "Goblin Blastronauts 6");
        let (named, optional, resolved) = keyed("Vrondiss, Rage of Ancients", &|def| {
            def.mode == TriggerMode::RolledDie
        });
        let effect_named = resolved.as_ref().is_some_and(|resolved| {
            crate::game::resolution_prompt::effect_names_choice(&resolved.effect)
        });
        assert!(
            named && optional && !target(&resolved) && !effect_named,
            "Vrondiss"
        );
        // A keyed execute's target.
        for (case, (named, optional, resolved)) in [
            ("Dee Kay 6", keyed("Dee Kay, Finder of the Lost", &rolls(6))),
            (
                "Minotaur win",
                keyed("Karplusan Minotaur", &flips(CoinFlipResult::Won)),
            ),
            (
                "Minotaur lose",
                keyed("Karplusan Minotaur", &flips(CoinFlipResult::Lost)),
            ),
        ] {
            assert!(named && !optional && target(&resolved), "{case}");
        }
        for (case, (named, ..)) in [
            ("Dee Kay 2", keyed("Dee Kay, Finder of the Lost", &rolls(2))),
            ("Monoxa", keyed("Monoxa, Midway Manager", &|_| true)),
            ("Hammer Jammer", keyed("Hammer Jammer", &|_| true)),
        ] {
            assert!(!named, "{case}");
        }
        // A drawing branch, read from the ability that draws.
        let outcomes_of = |def: &crate::types::ability::AbilityDefinition| {
            let branches: Vec<bool> = outcome_branches(&def.effect)
                .into_iter()
                .map(|branch| outcome_names_choice(branch, ObjectId(1), PlayerId(0)))
                .collect();
            (
                branch_choice_outcomes(&def.effect, ObjectId(1), PlayerId(0)),
                branches,
            )
        };
        let drawing = |name: &str| {
            let face = face(name);
            let def = (face.triggers.iter())
                .filter_map(|trigger| trigger.execute.as_deref())
                .chain(face.abilities.iter())
                .find(|def| !outcome_branches(&def.effect).is_empty())
                .unwrap_or_else(|| panic!("{name} draws an outcome"));
            outcomes_of(def)
        };
        let every_d20: Vec<DrawnResult> = (1..=20)
            .map(|natural| DrawnResult::Die { sides: 20, natural })
            .collect();
        assert_eq!(
            drawing("Myrkul's Edict"),
            (every_d20.clone(), vec![true, true, true])
        );
        let earth_cult = {
            let mut scenario = crate::game::scenario::GameScenario::new();
            let id = scenario
                .add_creature_from_oracle(
                    PlayerId(0),
                    "Earth-Cult Elemental",
                    6,
                    6,
                    "Siege Monster — When this creature enters, roll a d20.\n1—9 | Each player \
                     sacrifices a permanent of their choice.\n10—19 | Each opponent sacrifices \
                     a permanent of their choice.\n20 | Each opponent sacrifices two permanents \
                     of their choice.",
                )
                .id();
            let runner = scenario.build();
            (runner.state().objects[&id].trigger_definitions.iter_all())
                .find_map(|entry| entry.definition.execute.as_deref().map(outcomes_of))
                .expect("Earth-Cult Elemental's enter trigger rolls")
        };
        assert_eq!(earth_cult, (every_d20.clone(), vec![true, true, true]));
        // "Roll a d20 and subtract the number of cards in your hand.": only the 20 names a
        // choice, and a modified die records every natural.
        assert_eq!(
            drawing("The Deck of Many Things"),
            (every_d20, vec![false, false, true])
        );
        assert_eq!(drawing("Chaotic Goo"), (Vec::new(), vec![false, false]));
        assert_eq!(
            drawing("Swarming Goblins"),
            (Vec::new(), vec![false, false, false])
        );
        assert_eq!(drawing("Crazed Firecat"), (Vec::new(), vec![false]));
        let (outcomes, branches) = drawing("Strategy, Schmategy");
        assert!(
            outcomes.is_empty() && !branches[4],
            "Strategy, Schmategy: {branches:?}"
        );
    }

    /// CR 104.4b: a step that shows several dice or coins, or rolls a die with no numerical result
    /// (a planar roll, CR 706.7), is one no forced outcome reproduces, so a recorded choice-opening
    /// outcome keeps the offer's count; with none recorded the loop is still a draw.
    #[test]
    fn a_step_no_forced_outcome_reproduces_keeps_the_count() {
        let state = GameState::new_two_player(7);
        let die = |result| GameEvent::DieRolled {
            player_id: PlayerId(0),
            sides: 20,
            result,
            pre_entry_source: None,
        };
        let planar = GameEvent::PlanarDieRolled {
            player_id: PlayerId(0),
            face: crate::game::planechase::PlanarDieFace::Blank,
        };
        let opened = DrawnResult::Die {
            sides: 20,
            natural: 7,
        };
        let noted = |events: &[GameEvent], opens: bool| {
            let mut before = BeforeStep::of(&state);
            if opens {
                before.branch_choices = vec![opened];
            }
            let mut record = OutcomeRecord::default();
            record.note(before, &state, 1, events);
            let stops = an_outcome_may_stop(&record.choices, record.unforceable, |_| {
                OptionProof::Continues
            });
            (record.unforceable, stops)
        };
        assert_eq!(noted(&[die(Some(3))], true), (false, false));
        assert_eq!(noted(&[die(Some(3)), die(Some(9))], true), (true, true));
        assert_eq!(noted(&[die(None)], true), (true, true));
        assert_eq!(noted(&[planar], true), (true, true));
        assert_eq!(noted(&[die(Some(3)), die(Some(9))], false), (true, false));
        assert!(an_outcome_may_stop(&[opened], false, |_| OptionProof::Ends));
    }

    #[test]
    fn face_only_coin_alternatives_preserve_neither_and_do_not_reverse_a_fixed_win() {
        use crate::types::ability::{CoinFace, CoinFlipResult};

        let coin = |won, face, result| GameEvent::CoinFlipped {
            player_id: PlayerId(0),
            won,
            reading: Some(CoinFlipReading::FaceOnly { face, result }),
        };
        // CR 705.2 + CR 705.3: Either ordinary face is possible without a result;
        // an indicated heads-and-won is not reversible to an apparent loss.
        let heads = coin(true, CoinFace::Heads, None);
        let tails = coin(false, CoinFace::Tails, None);
        let fixed = coin(true, CoinFace::Heads, Some(CoinFlipResult::Won));
        assert_eq!(
            possible_outcomes(&[tails.clone(), fixed.clone()]),
            [heads, tails, fixed]
        );
    }

    /// CR 104.4b: a second drawing step before the period's frame comes round keeps the count.
    #[test]
    fn a_period_drawing_in_two_steps_keeps_the_count() {
        let state = GameState::new_two_player(7);
        let d20 = GameEvent::DieRolled {
            player_id: PlayerId(0),
            sides: 20,
            result: Some(3),
            pre_entry_source: None,
        };
        let coin = GameEvent::CoinFlipped {
            player_id: PlayerId(0),
            won: true,
            reading: None,
        };
        let opened = DrawnResult::Die {
            sides: 20,
            natural: 7,
        };
        let periods = |periods: &[&[(u64, &[GameEvent])]]| {
            let mut record = OutcomeRecord::default();
            for steps in periods {
                record.came_round();
                for &(drawn, events) in steps.iter() {
                    let mut before = BeforeStep::of(&state);
                    before.branch_choices = vec![opened];
                    record.note(before, &state, drawn, events);
                }
            }
            let stops = an_outcome_may_stop(&record.choices, record.unforceable, |_| {
                OptionProof::Continues
            });
            (record.unforceable, stops)
        };
        let one = std::slice::from_ref(&d20);
        assert_eq!(periods(&[&[(1, one), (1, one)]]), (true, true));
        assert_eq!(
            periods(&[&[(1, one), (1, std::slice::from_ref(&coin))]]),
            (true, true)
        );
        assert_eq!(periods(&[&[(1, one)], &[(1, one)]]), (false, false));
        assert_eq!(periods(&[&[(2, one)]]), (false, false));
        assert_eq!(periods(&[&[(1, one), (0, &[])]]), (false, false));
    }

    /// CR 104.4b + CR 603.6a: the frame's top trigger resolving again over another entry or at
    /// another depth can be a point inside the period, so a draw on each side of it keeps the count;
    /// only at the frame's own depth over its own entry did the frame come round.
    #[test]
    fn a_draw_on_each_side_of_a_point_inside_the_period_keeps_the_count() {
        const TOP: &str = "Ajani's Welcome";
        let stack = |names: &[&str]| {
            let mut state = with_stack(&[1, 2, 3][..names.len()]);
            for (entry, name) in state.stack.iter_mut().zip(names) {
                let StackEntryKind::TriggeredAbility { source_name, .. } = &mut entry.kind else {
                    unreachable!("with_stack builds triggered abilities")
                };
                *source_name = (*name).to_owned();
            }
            state.waiting_for = WaitingFor::Priority {
                player: PlayerId(0),
            };
            state
        };
        let frame = stack(&["Animate Dead", TOP]);
        let end = FrameEnd::of(&frame, PlayerId(0), PeriodReach::InStep, frame.stack.len());
        let start = play_trace::WindowKey::of(&frame);
        let d20 = GameEvent::DieRolled {
            player_id: PlayerId(0),
            sides: 20,
            result: Some(3),
            pre_entry_source: None,
        };
        let drawn_across = |point: GameState| {
            assert!(
                end.reached(start, &point, None),
                "reach: the point is a frame end"
            );
            let mut record = OutcomeRecord::default();
            let draw = |record: &mut OutcomeRecord| {
                let mut before = BeforeStep::of(&frame);
                before.branch_choices = vec![DrawnResult::Die {
                    sides: 20,
                    natural: 7,
                }];
                record.note(before, &frame, 1, std::slice::from_ref(&d20));
            };
            draw(&mut record);
            end.came_round(&point, &mut record);
            draw(&mut record);
            record.unforceable
        };
        assert_eq!(
            [
                stack(&["Worldgorger Dragon", TOP]),
                stack(&["Animate Dead", TOP]),
                stack(&["Animate Dead", "Worldgorger Dragon", TOP]),
                stack(&["Worldgorger Dragon", "Animate Dead", TOP]),
            ]
            .map(drawn_across),
            [true, false, true, true]
        );
    }

    /// CR 706.2 + CR 705.1: a held forced outcome shows on every draw of its kind and on no
    /// other, each draw still advancing the generator as an unforced one would, and dropping the
    /// guard restores what was held before.
    #[test]
    fn a_forced_outcome_shows_on_draws_of_its_kind_while_held() {
        use crate::game::effects::flip_coin::flip_actual;
        use crate::game::effects::roll_die::roll_natural;
        use crate::types::ability::CoinFlipResult;
        let other = |coin| match coin {
            CoinFlipResult::Won => CoinFlipResult::Lost,
            CoinFlipResult::Lost => CoinFlipResult::Won,
        };
        let start = GameState::new_two_player(7);
        let mut free = start.clone();
        let d20 = roll_natural(&mut free, 20);
        let d6 = roll_natural(&mut free, 6);
        let coin = flip_actual(&mut free);
        let second_coin = flip_actual(&mut free);
        let second_d20 = roll_natural(&mut free, 20);
        let third_d20 = roll_natural(&mut free, 20);

        let mut forced = start;
        let natural = d20 % 20 + 1;
        {
            let _die = ForcedDraw::enter(DrawnResult::Die { sides: 20, natural });
            assert_eq!(roll_natural(&mut forced, 20), natural);
            assert_eq!(roll_natural(&mut forced, 6), d6);
            assert_eq!(flip_actual(&mut forced), coin);
            {
                let _coin = ForcedDraw::enter(DrawnResult::Coin(other(second_coin)));
                assert_eq!(flip_actual(&mut forced), other(second_coin));
                assert_eq!(roll_natural(&mut forced, 20), second_d20);
            }
            assert_eq!(forced_natural(20), Some(natural));
        }
        assert_eq!(forced_natural(20), None);
        assert_eq!(roll_natural(&mut forced, 20), third_d20);
    }

    /// CR 608.2d + CR 706.6 + CR 705.1: while outcomes are admitted the proof also enumerates a
    /// named choice among several options and an exact card choice short of every card, and
    /// answers their one-option forms and a keep among identical results; outside, both readers
    /// are the live classifier's. Optional, up-to and cost choices and a keep between differing
    /// coins stay outside the domain.
    #[test]
    fn the_proof_domain_admits_named_and_card_choices_only_while_outcomes_are_admitted() {
        use crate::types::ability::{
            ChoiceType, EffectKind, FreeEntry, ObjectSelectionCardinality,
        };
        let (a, b) = (ObjectId(11), ObjectId(12));
        let named = |options: &[&str], free_entry: Option<FreeEntry>| {
            let mut state = GameState::new_two_player(7);
            state.waiting_for = WaitingFor::NamedChoice {
                purpose: None,
                prior_quality_choices: vec![],
                substituted_quality: None,
                decision_subject_id: None,
                free_entry,
                player: PlayerId(0),
                choice_type: ChoiceType::opponent(),
                options: options.iter().map(|option| option.to_string()).collect(),
                source: None,
                persist_player: None,
            };
            state
        };
        let zone = |cards: Vec<ObjectId>, count: usize, up_to: bool, is_cost_payment: bool| {
            let mut state = GameState::new_two_player(7);
            state.waiting_for = WaitingFor::EffectZoneChoice {
                prior_choices: Default::default(),
                performed_by: None,
                player: PlayerId(0),
                cards,
                count,
                min_count: 0,
                up_to,
                source_id: ObjectId(100),
                effect_kind: EffectKind::Sacrifice,
                zone: crate::types::zones::Zone::Battlefield,
                destination: None,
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
                is_cost_payment,
                enters_modified_if: None,
                duration: None,
                privacy_zones: None,
                entry_withheld: None,
            };
            state
        };
        let die_keep = || {
            let mut state = GameState::new_two_player(7);
            state.waiting_for = WaitingFor::DieKeepChoice {
                player: PlayerId(0),
                results: vec![5, 5, 9],
                ignorable_indices: vec![0, 1],
                ignore_count: 1,
            };
            state
        };
        use crate::types::ability::CoinFlipResult;
        let coin_keep = |sets: &[&[CoinFlipResult]]| {
            let mut state = GameState::new_two_player(7);
            state.waiting_for = WaitingFor::CoinFlipKeepChoice {
                player: PlayerId(0),
                sets: sets.iter().map(|coins| coins.to_vec()).collect(),
                call: None,
            };
            state
        };
        let choose = |choice: &str| GameAction::ChooseOption {
            choice: choice.to_string(),
        };
        let select = |cards: Vec<ObjectId>| GameAction::SelectCards { cards };
        let read = |prompt: &GameState| (proof_point(prompt), proof_forced_answer(prompt));
        let live = [
            reveal_prompt(vec![a, b], ObjectSelectionCardinality::AnyNumber),
            reveal_prompt(vec![a], ObjectSelectionCardinality::SINGLE),
        ];
        let admitted = [
            named(&["1", "2"], None),
            named(&["1"], None),
            zone(vec![a, b], 1, false, false),
            zone(vec![a, b], 2, false, false),
            die_keep(),
            coin_keep(&[&[CoinFlipResult::Lost, CoinFlipResult::Lost]]),
            coin_keep(&[
                &[CoinFlipResult::Lost, CoinFlipResult::Lost],
                &[CoinFlipResult::Won, CoinFlipResult::Won],
            ]),
        ];
        let refused = [
            named(&["1", "2"], Some(FreeEntry::Number { min: 0, max: 9 })),
            zone(vec![a, b], 1, true, false),
            zone(vec![a, b], 1, false, true),
            zone(vec![a, b], 2, false, true),
            coin_keep(&[&[CoinFlipResult::Won, CoinFlipResult::Lost]]),
            coin_keep(&[
                &[CoinFlipResult::Lost, CoinFlipResult::Lost],
                &[CoinFlipResult::Won, CoinFlipResult::Lost],
            ]),
        ];
        let live_reads = [
            (Some(ChoicePoint::ResolutionSet), None),
            (None, Some(select(vec![a]))),
        ];

        assert_eq!(live.each_ref().map(read), live_reads);
        for prompt in admitted.iter().chain(&refused) {
            assert_eq!(read(prompt), (None, None), "{:?}", prompt.waiting_for);
        }

        let _admitted = OutcomesAdmitted::enter();
        assert_eq!(live.each_ref().map(read), live_reads);
        assert_eq!(
            admitted.each_ref().map(read),
            [
                (Some(ChoicePoint::ResolutionSet), None),
                (None, Some(choose("1"))),
                (Some(ChoicePoint::ResolutionSet), None),
                (None, Some(select(vec![a, b]))),
                (
                    None,
                    Some(GameAction::SelectDieRolls {
                        ignore_indices: vec![0]
                    })
                ),
                (
                    None,
                    Some(GameAction::SelectCoinFlips {
                        keep_indices: vec![0]
                    })
                ),
                (
                    None,
                    Some(GameAction::SelectCoinFlips {
                        keep_indices: vec![0, 0]
                    })
                ),
            ]
        );
        for prompt in &refused {
            assert_eq!(read(prompt), (None, None), "{:?}", prompt.waiting_for);
        }
        assert_eq!(
            choice_options(&admitted[0], ORDER_EDGES),
            Some(vec![choose("1"), choose("2")])
        );
        assert_eq!(
            choice_options(&admitted[2], ORDER_EDGES),
            Some(vec![select(vec![a]), select(vec![b])])
        );
    }

    /// CR 400.7 + CR 508.1a + CR 509.1a: a replayed attack or block declaration names, through the
    /// minted-object mapping, each attacker, attacked permanent, band member and blocker; an
    /// object the period did not mint keeps its id. No card text is exercised.
    #[test]
    fn a_replayed_combat_declaration_names_the_replays_objects() {
        use crate::game::combat::AttackTarget;
        let state = GameState::new_two_player(7);
        let map = |id: ObjectId| if id.0 >= 10 { ObjectId(id.0 + 100) } else { id };
        let attacks = GameAction::DeclareAttackers {
            attacks: vec![
                (ObjectId(10), AttackTarget::Player(PlayerId(1))),
                (ObjectId(11), AttackTarget::Planeswalker(ObjectId(12))),
                (ObjectId(3), AttackTarget::Battle(ObjectId(13))),
            ],
            bands: vec![vec![ObjectId(10), ObjectId(3)]],
        };
        assert_eq!(
            renamed(&attacks, map, &state),
            GameAction::DeclareAttackers {
                attacks: vec![
                    (ObjectId(110), AttackTarget::Player(PlayerId(1))),
                    (ObjectId(111), AttackTarget::Planeswalker(ObjectId(112))),
                    (ObjectId(3), AttackTarget::Battle(ObjectId(113))),
                ],
                bands: vec![vec![ObjectId(110), ObjectId(3)]],
            }
        );
        let blocks = GameAction::DeclareBlockers {
            assignments: vec![(ObjectId(4), ObjectId(10)), (ObjectId(14), ObjectId(5))],
        };
        assert_eq!(
            renamed(&blocks, map, &state),
            GameAction::DeclareBlockers {
                assignments: vec![(ObjectId(4), ObjectId(110)), (ObjectId(114), ObjectId(5))],
            }
        );
    }

    fn object_at(state: &mut GameState, id: u64, name: &str) -> ObjectId {
        state.next_object_id = id;
        crate::game::zones::create_object(
            state,
            crate::types::identifiers::CardId(0),
            PlayerId(0),
            name.to_string(),
            crate::types::zones::Zone::Battlefield,
        )
    }

    /// CR 400.7 + CR 111.7: an id the repetition minted before a recorded answer is rebound only
    /// when the replay no longer holds it (a consumed Food); one the replay still holds (a Shrieking
    /// Drake that stays) names the object recorded; one the period minted before the answer is
    /// rebound either way, and one below both floors never is.
    #[test]
    fn an_id_below_the_record_floor_is_rebound_only_when_the_replay_lost_it() {
        let mut replay = GameState::new_two_player(7);
        let drake = object_at(&mut replay, 40, "Shrieking Drake");
        replay.next_object_id = 60;
        let item = PeriodItem {
            seat: PlayerId(0),
            action: GameAction::PassPriority,
            play: None,
            mandatory_answer: false,
            next_object_id: 50,
            minted_since: 45,
            repetition_since: 40,
            cost_move: None,
            point: None,
            ordered: None,
            trigger_source: None,
            top: None,
            hidden_read: None,
            searched_library: None,
            payments: Payments::default(),
        };
        assert_eq!(drake, ObjectId(40));
        assert_eq!(item.rebound_id(drake, &replay), drake, "held");
        assert_eq!(item.rebound_id(ObjectId(41), &replay), ObjectId(51), "lost");
        assert_eq!(
            item.rebound_id(ObjectId(46), &replay),
            ObjectId(56),
            "period"
        );
        assert_eq!(
            item.rebound_id(ObjectId(39), &replay),
            ObjectId(39),
            "older"
        );
    }

    /// CR 400.7: an id is minted exactly when `rebound_id` rebinds it, the repetition's ids the
    /// replay lost included.
    /// The Food of Chatterfang, Squirrel General + Warren Soultrader + Academy Manufactor is one
    /// such id at `refused_role`'s play source.
    #[test]
    fn minted_before_agrees_with_rebound_id() {
        let mut replay = GameState::new_two_player(7);
        let drake = object_at(&mut replay, 40, "Shrieking Drake");
        replay.next_object_id = 60;
        let item = PeriodItem {
            seat: PlayerId(0),
            action: GameAction::PassPriority,
            play: None,
            mandatory_answer: false,
            next_object_id: 50,
            minted_since: 45,
            repetition_since: 40,
            cost_move: None,
            point: None,
            ordered: None,
            trigger_source: None,
            top: None,
            hidden_read: None,
            searched_library: None,
            payments: Payments::default(),
        };
        for (id, minted) in [(drake, false), (ObjectId(41), true), (ObjectId(46), true)] {
            assert_eq!(item.minted_before(id, &replay), minted, "{id:?}");
            assert_eq!(item.rebound_id(id, &replay) != id, minted, "{id:?}");
        }
    }

    /// CR 400.7: every object-naming action names, through the minted-object mapping, the replay's
    /// object, an incarnation pin naming it as the replay holds it; a pin whose replacement the
    /// replay does not hold keeps the object recorded.
    #[test]
    fn every_object_naming_action_names_the_replays_objects() {
        use crate::types::game_state::{CounterCostChoice, CounterRemovalResponse};
        use crate::types::identifiers::ObjectIncarnationRef;
        use crate::types::mana::{
            ManaSourceOutput, ManaSourcePenalty, ManaSourceSelection, ManaType,
        };
        let mut state = GameState::new_two_player(7);
        let made = object_at(&mut state, 110, "Food");
        state.objects.get_mut(&made).expect("made").incarnation = 3;
        let map = |id: ObjectId| if id.0 >= 10 { ObjectId(id.0 + 100) } else { id };
        let counters = |id: u64| GameAction::ChooseCountersToRemove {
            response: CounterRemovalResponse::Remove(vec![CounterCostChoice {
                object_id: ObjectId(id),
                counter_type: crate::types::counter::CounterType::Plus1Plus1,
                count: 1,
            }]),
        };
        assert_eq!(renamed(&counters(10), map, &state), counters(110));
        for (recorded, replayed) in [
            (
                GameAction::ChooseRingBearer {
                    target: ObjectId(11),
                },
                GameAction::ChooseRingBearer {
                    target: ObjectId(111),
                },
            ),
            (
                GameAction::ChooseLegend { keep: ObjectId(12) },
                GameAction::ChooseLegend {
                    keep: ObjectId(112),
                },
            ),
            (
                GameAction::Equip {
                    equipment_id: ObjectId(3),
                    target_id: ObjectId(13),
                },
                GameAction::Equip {
                    equipment_id: ObjectId(3),
                    target_id: ObjectId(113),
                },
            ),
            (
                GameAction::SelectCards {
                    cards: vec![ObjectId(14), ObjectId(4)],
                },
                GameAction::SelectCards {
                    cards: vec![ObjectId(114), ObjectId(4)],
                },
            ),
        ] {
            assert_eq!(renamed(&recorded, map, &state), replayed);
        }
        let tap = |source: ObjectIncarnationRef| GameAction::TapLandForMana {
            selection: ManaSourceSelection {
                source,
                ability_index: None,
                mana_type: ManaType::Black,
                output: ManaSourceOutput::Concrete(ManaType::Black),
                atomic_combination: None,
                restrictions: Vec::new(),
                penalty: ManaSourcePenalty::None,
                taps_for_mana: Vec::new(),
            },
            payment_mode: crate::types::game_state::CastPaymentMode::Auto,
        };
        assert_eq!(
            renamed(&tap(ObjectIncarnationRef::of(ObjectId(10), 0)), map, &state),
            tap(ObjectIncarnationRef::of(made, 3)),
            "held: named as the replay holds it"
        );
        assert_eq!(
            renamed(&tap(ObjectIncarnationRef::of(ObjectId(15), 0)), map, &state),
            tap(ObjectIncarnationRef::of(ObjectId(15), 0)),
            "not held: the object recorded"
        );
        assert_eq!(
            renamed(&GameAction::PassPriority, map, &state),
            GameAction::PassPriority
        );
    }

    /// CR 733.2a + CR 117.3c + CR 405.5: a play is due only at its seat's priority and its depth,
    /// and above the standing depth only with the entry it was made over on top.
    #[test]
    fn a_play_is_due_at_its_seat_and_depth_over_its_own_entry() {
        use crate::types::game_state::StackEntryKind;
        let (p0, p1) = (PlayerId(0), PlayerId(1));
        let at = |names: &[&str], priority: PlayerId| {
            let ids: Vec<u64> = (1..=names.len() as u64).collect();
            let mut state = with_stack(&ids);
            for (entry, name) in state.stack.iter_mut().zip(names) {
                if let StackEntryKind::TriggeredAbility { source_name, .. } = &mut entry.kind {
                    *source_name = (*name).to_owned();
                }
            }
            state.waiting_for = WaitingFor::Priority { player: priority };
            state
        };
        let play = |depth: usize, over: &GameState| PeriodItem {
            seat: p0,
            action: GameAction::PassPriority,
            play: Some((depth, PromptClass::Priority)),
            mandatory_answer: false,
            next_object_id: 0,
            minted_since: 0,
            repetition_since: 0,
            cost_move: None,
            point: None,
            ordered: None,
            trigger_source: None,
            top: top_of_stack(over),
            hidden_read: None,
            searched_library: None,
            payments: Payments::default(),
        };
        let end = |standing_depth| {
            FrameEnd::of(
                &GameState::new_two_player(7),
                p0,
                PeriodReach::InStep,
                standing_depth,
            )
        };
        let (under_x, under_y) = (at(&["X"], p0), at(&["Y"], p0));
        let over_x = play(1, &under_x);
        assert!(over_x.due(&under_x, &end(0)), "its own entry on top");
        assert!(!over_x.due(&under_y, &end(0)), "another entry at its depth");
        assert!(
            !over_x.due(&at(&["X"], p1), &end(0)),
            "another seat's priority"
        );
        assert!(over_x.due(&under_y, &end(1)), "at the standing depth");
        let empty = at(&[], p0);
        assert!(play(0, &empty).due(&empty, &end(0)), "an empty stack");
    }

    /// CR 603.3b: the replay's top is a batched sibling only when it went onto the stack with the
    /// cycle's last resolution of its trigger. The log and the top entry are the seam, so a
    /// hand-built triggered entry stands in for a card.
    #[test]
    fn a_top_is_a_batched_sibling_only_by_its_recorded_placement() {
        use crate::types::game_state::StackEntryKind;
        let sibling = |top_name: &str, one_batch: bool| {
            let mut state = with_stack(&[1]);
            if let StackEntryKind::TriggeredAbility { source_name, .. } = &mut state.stack[0].kind {
                *source_name = top_name.to_owned();
            }
            state.trigger_placements.place(ObjectId(1));
            let logged = state.trigger_placements.of(ObjectId(1));
            if !one_batch {
                state.trigger_placements.priority_received();
                state.trigger_placements.place(ObjectId(1));
            }
            let _log = CycleResolutions::enter();
            note_cycle_resolution(
                TopOfStack::Trigger(Occurrence::of("Soul's Attendant", None)),
                logged,
            );
            top_is_batched_sibling(&state)
        };
        assert!(sibling("Soul's Attendant", true), "one batch");
        assert!(!sibling("Soul's Attendant", false), "separate batches");
        assert!(
            !sibling("Soul Warden", true),
            "no logged resolution of the top's trigger"
        );
    }

    mod library_search_record {
        use super::*;
        use crate::game::scenario::{GameRunner, GameScenario, P0, P1};
        use crate::game::scenario_db::GameScenarioDbExt;
        use crate::game::visibility::HIDDEN_CARD_NAME;
        use crate::test_support::shared_card_db;
        use crate::types::game_state::{CastPaymentMode, LibrarySearchMemory};
        use crate::types::mana::{ManaType, ManaUnit};
        use crate::types::phase::Phase;
        use crate::types::zones::Zone;

        /// Wight of the Reliquary ("{T}, Sacrifice another creature: Search your library for a
        /// land card, put it onto the battlefield tapped, then shuffle.") and two Grizzly Bears on
        /// P0's battlefield over eight Forests in P0's library; `customize` adds the rest.
        fn wight_board(customize: impl FnOnce(&mut GameScenario)) -> (GameRunner, ObjectId) {
            let db = shared_card_db();
            let mut scenario = GameScenario::new();
            scenario.at_phase(Phase::PreCombatMain);
            let wight = scenario.add_real_card(P0, "Wight of the Reliquary", Zone::Battlefield, db);
            for _ in 0..2 {
                scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
            }
            for _ in 0..8 {
                scenario.add_real_card(P0, "Forest", Zone::Library, db);
            }
            for _ in 0..8 {
                scenario.add_real_card(P1, "Island", Zone::Library, db);
            }
            customize(&mut scenario);
            (scenario.build(), wight)
        }

        fn mana(kind: ManaType, count: usize) -> Vec<ManaUnit> {
            std::iter::repeat_n(ManaUnit::new(kind, ObjectId(0), false, vec![]), count).collect()
        }

        fn act(runner: &mut GameRunner, action: GameAction) -> Vec<GameEvent> {
            let shown = format!("{action:?}");
            runner
                .act(action)
                .unwrap_or_else(|error| panic!("{shown} rejected: {error:?}"))
                .events
        }

        fn activate(runner: &mut GameRunner, source: ObjectId) {
            let _ = act(
                runner,
                GameAction::ActivateAbility {
                    source_id: source,
                    ability_index: 0,
                    payment_mode: CastPaymentMode::Auto,
                },
            );
        }

        /// Answers each prompt until priority returns over an empty stack or `until` holds: a cost
        /// sacrifices a Grizzly Bears, a search takes `pick` of its pool, and a target is `target`.
        /// The events the answers emitted.
        fn settle(
            runner: &mut GameRunner,
            pick: fn(&GameState, &[ObjectId]) -> Vec<ObjectId>,
            target: TargetRef,
            until: impl Fn(&GameState) -> bool,
        ) -> Vec<GameEvent> {
            let mut events = Vec::new();
            for _ in 0..64 {
                let state = runner.state();
                if until(state) {
                    return events;
                }
                let action = match &state.waiting_for {
                    WaitingFor::Priority { .. } if state.stack.is_empty() => return events,
                    WaitingFor::Priority { .. } => GameAction::PassPriority,
                    WaitingFor::PayCost { choices, .. } => GameAction::SelectCards {
                        cards: (choices.iter())
                            .filter(|id| state.objects[*id].name == "Grizzly Bears")
                            .take(1)
                            .copied()
                            .collect(),
                    },
                    WaitingFor::SearchChoice { cards, .. } => GameAction::SelectCards {
                        cards: pick(state, cards),
                    },
                    WaitingFor::TargetSelection { .. }
                    | WaitingFor::TriggerTargetSelection { .. } => GameAction::ChooseTarget {
                        target: Some(target.clone()),
                    },
                    other => panic!("unexpected prompt {other:?}"),
                };
                events.extend(act(runner, action));
            }
            panic!("the board did not settle");
        }

        fn first(_: &GameState, pool: &[ObjectId]) -> Vec<ObjectId> {
            pool.iter().take(1).copied().collect()
        }

        fn none(_: &GameState, _: &[ObjectId]) -> Vec<ObjectId> {
            Vec::new()
        }

        fn never(_: &GameState) -> bool {
            false
        }

        /// P0 activates the Wight and finds a Forest; its record is current once it resolves.
        fn wight_search(runner: &mut GameRunner, wight: ObjectId) {
            activate(runner, wight);
            let _ = settle(runner, first, TargetRef::Player(P0), never);
            assert!(
                LibrarySearchMemory::current(runner.state(), P0).is_some(),
                "reach guard: the Wight's search left a current record"
            );
        }

        fn current(runner: &GameRunner) -> bool {
            LibrarySearchMemory::current(runner.state(), P0).is_some()
        }

        /// CR 701.23a + CR 701.20d + CR 701.20e: the record stays current through a shuffle, and through a
        /// shuffle that made the cards it looked at new objects; Hedron Crab's mill ("target
        /// player mills three cards.") and Junktroller's "Put target card from a graveyard on the
        /// bottom of its owner's library." change the library's contents and end it.
        #[test]
        fn a_search_record_is_current_only_while_the_library_holds_what_it_saw() {
            let db = shared_card_db();
            let mut crab = ObjectId(0);
            let (mut runner, wight) = wight_board(|scenario| {
                crab = scenario.add_real_card(P0, "Hedron Crab", Zone::Battlefield, db);
            });
            activate(&mut runner, wight);
            let crab_waits = |state: &GameState| {
                matches!(state.waiting_for, WaitingFor::Priority { .. })
                    && state.stack.iter().any(|entry| entry.source_id == crab)
            };
            let _ = settle(&mut runner, first, TargetRef::Player(P0), crab_waits);
            assert!(current(&runner), "reach guard: current before the mill");
            let _ = settle(&mut runner, first, TargetRef::Player(P0), never);
            assert_eq!(
                runner.state().players[0].graveyard.len(),
                4,
                "the Crab milled P0"
            );
            assert!(!current(&runner), "a mill ends the record");

            let mut junktroller = ObjectId(0);
            let (mut runner, wight) = wight_board(|scenario| {
                junktroller = scenario.add_real_card(P0, "Junktroller", Zone::Battlefield, db);
            });
            wight_search(&mut runner, wight);
            let bears = runner.state().players[0].graveyard[0];
            activate(&mut runner, junktroller);
            let _ = settle(&mut runner, first, TargetRef::Object(bears), never);
            assert_eq!(runner.state().objects[&bears].zone, Zone::Library);
            assert!(!current(&runner), "an arrival ends the record");

            let mut soothsaying = ObjectId(0);
            let (mut runner, wight) = wight_board(|scenario| {
                soothsaying = scenario.add_real_card(P0, "Soothsaying", Zone::Battlefield, db);
                scenario.with_mana_pool(
                    P0,
                    [mana(ManaType::Blue, 2), mana(ManaType::Colorless, 3)].concat(),
                );
            });
            wight_search(&mut runner, wight);
            activate(&mut runner, soothsaying);
            let shuffled = settle(&mut runner, first, TargetRef::Player(P0), never);
            assert!(
                shuffled.iter().any(|event| matches!(
                    event,
                    GameEvent::PlayerPerformedAction {
                        player_id: P0,
                        action: crate::types::events::PlayerActionKind::ShuffledLibrary,
                        ..
                    }
                )),
                "reach guard: Soothsaying shuffled"
            );
            assert!(current(&runner), "a shuffle keeps the record");
            // Hand-built: the engine's shuffle does not make the cards it reorders new objects.
            for id in runner.state().players[0].library.clone() {
                runner
                    .state_mut()
                    .objects
                    .get_mut(&id)
                    .expect("in library")
                    .bump_incarnation();
            }
            assert!(
                current(&runner),
                "new objects of the same cards keep the record"
            );
        }

        /// Scholarship Sponsor's "each player who controls fewer lands than the player who controls
        /// the most lands searches their library for a number of basic land cards less than or
        /// equal to the difference, puts those cards onto the battlefield tapped, then shuffles."
        /// resolves through the scoped search group, which keeps no record even with one searcher
        /// (here only P0), so it ends P0's record even when P0 finds nothing and the library's
        /// contents are unchanged.
        #[test]
        fn a_simultaneous_search_ends_the_searchers_record() {
            let db = shared_card_db();
            let mut sponsor = ObjectId(0);
            let (mut runner, wight) = wight_board(|scenario| {
                sponsor = scenario.add_real_card(P0, "Scholarship Sponsor", Zone::Hand, db);
                scenario.with_mana_pool(
                    P0,
                    [mana(ManaType::White, 1), mana(ManaType::Colorless, 3)].concat(),
                );
                for _ in 0..3 {
                    scenario.add_real_card(P1, "Island", Zone::Battlefield, db);
                }
            });
            wight_search(&mut runner, wight);
            drop(runner.cast(sponsor).commit());
            let scoped = |state: &GameState| matches!(state.waiting_for, WaitingFor::SearchChoice { player, .. } if player == P0);
            let _ = settle(&mut runner, none, TargetRef::Player(P0), scoped);
            assert!(
                runner.state().pending_scoped_library_search.is_some(),
                "premise: Scholarship Sponsor's search is the scoped group's"
            );
            let library = runner.state().players[0].library.len();
            let _ = settle(&mut runner, none, TargetRef::Player(P0), never);
            assert_eq!(
                runner.state().players[0].library.len(),
                library,
                "P0 found nothing"
            );
            assert!(
                !current(&runner),
                "the simultaneous search ended the record"
            );
        }

        /// CR 701.17a + CR 701.24a + CR 733.2a: P0's Icetill Explorer ("Landfall — Whenever a land
        /// you control enters, mill a card.") or Hedron Crab ("Landfall — Whenever a land you
        /// control enters, target player mills three cards.") aimed at P0 mills cards of a library
        /// no player knows the order of, so the period's next recorded Forest pick is refused on
        /// the hidden card.
        #[test]
        fn a_mill_of_the_searched_library_refuses_the_next_recorded_pick() {
            use crate::analysis::corpus::{
                scute_coralhelm_board, scute_coralhelm_crab_board, Driven,
            };
            let db = shared_card_db();
            for (label, board) in [
                (
                    "icetill",
                    scute_coralhelm_board(db, &[("Icetill Explorer", P0)]),
                ),
                ("crab", scute_coralhelm_crab_board(db)),
            ] {
                let (reading, state) = board
                    .expect("the corpus cards are in the fixture")
                    .played_to();
                assert!(
                    matches!(
                        reading,
                        Ok(Driven::Refused(OfferRefusal::UnpredictableOutcome {
                            source: OutcomeSource::HiddenCard,
                        }))
                    ),
                    "{label}: {reading:?}"
                );
                let graveyard = |seat: usize| -> Vec<&str> {
                    (state.players[seat].graveyard.iter())
                        .map(|id| state.objects[id].name.as_str())
                        .collect()
                };
                assert!(
                    graveyard(0).contains(&"Forest"),
                    "{label}: reach guard: P0's library was milled: {:?}",
                    graveyard(0)
                );
                assert!(graveyard(1).is_empty(), "{label}: P1 was not milled");
            }
        }

        /// CR 401.2 + CR 701.24a: a view's replayed search opens a window on the cards P0's record
        /// shows, and its shuffle, held, keeps the order, draws nothing, blanks them again and
        /// closes the window.
        #[test]
        fn a_views_search_window_shows_the_record_and_its_shuffle_blanks_it_again() {
            let db = shared_card_db();
            let mut second = ObjectId(0);
            let (mut runner, wight) = wight_board(|scenario| {
                second =
                    scenario.add_real_card(P0, "Wight of the Reliquary", Zone::Battlefield, db);
            });
            wight_search(&mut runner, wight);
            let _probe = SimulationProbeGuard::enter();
            let mut view = replay_base(runner.state(), P0);
            let library = view.players[0].library.clone();
            assert!(
                library
                    .iter()
                    .all(|id| view.objects[id].name == HIDDEN_CARD_NAME),
                "the view blanks P0's library"
            );
            let mut events = Vec::new();
            let mut play = |view: &mut GameState, seat, action| {
                step(
                    view,
                    seat,
                    action,
                    OfferRefusal::UnanswerablePrompt,
                    &mut events,
                )
                .expect("the view takes the action");
            };
            play(
                &mut view,
                P0,
                GameAction::ActivateAbility {
                    source_id: second,
                    ability_index: 0,
                    payment_mode: CastPaymentMode::Auto,
                },
            );
            let bears = match &view.waiting_for {
                WaitingFor::PayCost { choices, .. } => *choices
                    .iter()
                    .find(|id| view.objects[*id].name == "Grizzly Bears")
                    .expect("a Grizzly Bears to sacrifice"),
                other => panic!("unexpected prompt {other:?}"),
            };
            play(
                &mut view,
                P0,
                GameAction::SelectCards { cards: vec![bears] },
            );
            play(&mut view, P0, GameAction::PassPriority);
            play(&mut view, P1, GameAction::PassPriority);
            let WaitingFor::SearchChoice { cards, .. } = view.waiting_for.clone() else {
                panic!("the search prompts: {:?}", view.waiting_for);
            };
            assert_eq!(
                cards.len(),
                library.len(),
                "the window offers every card it shows"
            );
            assert!(cards.iter().all(|id| view.objects[id].name == "Forest"));
            assert_eq!(
                view.library_search_memory.as_deref().unwrap().open,
                Some(P0)
            );
            let order = view.players[0].library.clone();
            let word = view.rng.get_word_pos();
            let mut picked = Vec::new();
            step(
                &mut view,
                P0,
                GameAction::SelectCards {
                    cards: vec![cards[0]],
                },
                OfferRefusal::UnanswerablePrompt,
                &mut picked,
            )
            .expect("the view takes the pick");
            assert_eq!(view.library_search_memory.as_deref().unwrap().open, None);
            let left = &view.players[0].library;
            assert_eq!(
                left.iter().copied().collect::<Vec<_>>(),
                (order.iter().copied())
                    .filter(|id| *id != cards[0])
                    .collect::<Vec<_>>(),
                "the held shuffle keeps the order"
            );
            assert_eq!(
                view.rng.get_word_pos(),
                word,
                "the held shuffle draws nothing"
            );
            assert_eq!(
                (picked.iter())
                    .filter(|event| matches!(
                        event,
                        GameEvent::PlayerPerformedAction {
                            player_id: P0,
                            action: crate::types::events::PlayerActionKind::ShuffledLibrary,
                            ..
                        }
                    ))
                    .count(),
                1,
                "the held shuffle is still one shuffle"
            );
            assert!(
                left.iter()
                    .all(|id| view.objects[id].name == HIDDEN_CARD_NAME),
                "the shuffle blanked the cards still in the library"
            );
        }
    }
}
