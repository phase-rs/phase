//! Engine A — the **dynamic loop-confirmation** entry point.
//!
//! PR-0 gave the [`ResourceVector`] (the monotone axes a loop can pump) and
//! [`loop_states_equal_modulo_resources`] (board/zones/tap-state equal, resources
//! allowed to differ). PR-1 gave [`crate::analysis::LoopProbe`], which drives a
//! `GameRunner` and measures the per-iteration [`ResourceVector`] delta. This
//! module is the classifier that turns those two measurements into a
//! [`LoopCertificate`].
//!
//! # What "detection" means here
//!
//! [`detect_loop`] is the offline classifier: given two driven states plus a
//! per-cycle delta it answers "what resource is unbounded and how does this loop
//! win?" It is called by analysis code and the corpus test harness on a *driven*
//! `GameRunner`.
//!
//! [`live_mandatory_loop_winner`] is the live reducer's winner test
//! (`game::engine::reconcile_terminal_result`, CR 733.2a / CR 704.5a): at an
//! all-mandatory cascade whose board has returned identical modulo monotone resources
//! (and the volatile stack id, see `resource::project_out_resources`), or covers that board
//! by growth, while every living player but one loses life or gains poison each cycle, it
//! shortcuts to the forced loss instead
//! of halting on the resource ceiling. The confirmer (`game::period_confirm`) calls it on
//! the frames of a replayed period.
//!
//! # The detection rule (CR 733.2a — the shortcut, not the draw)
//!
//! A confirmed net-progress loop is the pair of conditions:
//!
//! 1. **Same board** — [`loop_states_equal_modulo_resources`] holds between the
//!    state at the start of a cycle and the state at the end (controller, zone,
//!    tap-state, attachments, object count, stack, phase, priority all identical;
//!    only the monotone resources may differ) — the *complement* of the strict CR 104.4b
//!    equality the live draw path uses — or the object-growth or counter-growth cover
//!    admits the pair.
//! 2. **Net progress** — the per-cycle [`ResourceVector::delta`] satisfies
//!    `ResourceVector::net_progress_for` for the loop's controller (≥1 axis grows without
//!    bound, no mana color falls, and the controller's own life does not fall).
//!
//! When both hold, the loop is repeatable without bound (CR 733.2a: a shortcut
//! that "repeats a specified number of times"), and [`detect_loop`] returns a
//! [`LoopCertificate`] naming the unbounded axes ([`ResourceVector::unbounded_components`])
//! and the derived [`WinKind`]. When either fails, it returns `None`.

use crate::analysis::decision_template::{DecisionTemplate, IterationCount};
use crate::analysis::resource::{
    loop_states_cover_modulo_growth, loop_states_equal_modulo_resources, BoardDelta, ResourceAxis,
    ResourceVector,
};
use crate::types::events::LossReason;
use crate::types::game_state::GameState;
use crate::types::player::PlayerId;
use crate::types::zones::Zone;
use serde::{Deserialize, Serialize};

/// How a confirmed net-progress loop reaches a win (or merely accrues unbounded
/// advantage), derived from its unbounded resource axes.
///
/// This is the engine-side, analysis-owned classification. It deliberately does
/// **not** reuse `phase-ai`'s `combo::WinKind` — that enum lives in a crate that
/// *depends on* `engine`, so it cannot be imported here, and it is a coarser
/// 3-variant author's-claim vocabulary (`ImmediateLoss` / `InfiniteLoop` /
/// `LethalDamage`). The detector classifies the *measured* unbounded axis, so it
/// needs the finer set below; PR-8 maps this onto `combo::WinKind` when it couples
/// the certificate into the AI.
///
/// PR-7 Phase 3: gains `Serialize`/`Deserialize` because it now rides inside
/// `WaitingFor::LoopShortcut`'s `LoopCertificate` and `ShortcutProposal` across the
/// serialization boundary (all fields are derived from public board state — no hidden
/// info). Serde default (externally tagged): each unit variant serializes as its bare
/// name string.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum WinKind {
    /// CR 704.5a: an opponent's life is driven to 0 or less — unbounded life loss
    /// from an opponent (damage without infect, CR 120.3a, or a drain).
    LethalDamage,
    /// CR 704.5c / CR 704.6b: an opponent reaches its configured poison-loss threshold — an
    /// unbounded poison (infect/proliferate-poison) loop.
    PoisonLoss,
    /// CR 104.3c / CR 121.4: an opponent's library is emptied (mill) such that the
    /// next draw — or the mill itself reaching 0 — loses them the game. Surfaces as
    /// an unbounded *downward* library axis on an opponent.
    Decking,
    /// CR 104.2: an explicit "you win the game" / "that player loses the game"
    /// effect fires each cycle (e.g. an Aetherflux-style life-payment, a
    /// Thassa's-Oracle-style deckout win). Also names a loop whose life and poison
    /// thresholds fall in the same repetition, which neither axis alone decides.
    ImmediateWin,
    /// CR 500.7: unbounded extra turns — a turns loop that wins by simply never
    /// passing the game back.
    ExtraTurns,
    /// A loop that accrues an unbounded *advantage* resource (mana, tokens, cards
    /// drawn, casts, combat phases, generic triggers, +1/+1 or loyalty counters,
    /// death/ETB/LTB/sac trigger engines) without, by itself, being a direct loss
    /// condition for an opponent. The canonical CR 733.2a beneficial loop; the
    /// payoff that converts the advantage to a win is a separate card.
    Advantage,
}

impl WinKind {
    /// Whether this outcome ENDS THE GAME at some repetition — a loss threshold crossed
    /// (CR 704.5a / CR 704.5c / CR 104.3c) or a printed win (CR 104.2) — rather than describing
    /// what the loop accrues as a whole. A game-ending outcome is the result of a take only where
    /// that take reaches the repetition it lands on; an accrual is the result of any take.
    pub fn ends_the_game(self) -> bool {
        match self {
            Self::LethalDamage | Self::PoisonLoss | Self::Decking | Self::ImmediateWin => true,
            Self::ExtraTurns | Self::Advantage => false,
        }
    }

    /// The win an opponent's loss for `reason` names.
    pub(crate) fn of_loss(reason: LossReason) -> WinKind {
        match reason {
            // CR 704.5a / CR 704.6a: a player or team with 0 or less life loses.
            LossReason::LifeTotal => WinKind::LethalDamage,
            // CR 704.5c / CR 704.6b: a player or team at its poison-loss threshold loses.
            LossReason::Poison => WinKind::PoisonLoss,
            // CR 704.5b: a player who drew from an empty library loses.
            LossReason::DrewFromEmptyLibrary => WinKind::Decking,
            LossReason::CommanderDamage
            | LossReason::Conceded
            | LossReason::EffectStatedLoss
            | LossReason::OpponentWon => WinKind::ImmediateWin,
        }
    }
}

/// CR 733.2a + CR 704.5a: the outcome a shortcut ending after `ending` reaches — part of "the
/// predictable results of the sequence of choices" — read off a certificate's (or proposal's)
/// `win_kind` and the repetition `win_kind_at` it is decided at. `None` where no outcome can be
/// stated for that ending.
///
/// * A fixed count reaches a game-ending outcome only when the proved crossing lies inside it; a
///   classification with no proved crossing states nothing about where the game ends, so no
///   fixed count claims it.
/// * An accrual (advantage, extra turns) is the result of any take that repeats at least once.
/// * A proposal without end performs no repetition, and zero repetitions reach nothing.
///
/// THE single authority the declare and respond projections (`game::interaction`) read, so a
/// dialog never re-derives an outcome from the raw classification.
pub fn outcome_at_ending(
    win_kind: Option<WinKind>,
    win_kind_at: Option<u32>,
    ending: &IterationCount,
) -> Option<WinKind> {
    let kind = win_kind?;
    match *ending {
        IterationCount::Fixed(0) | IterationCount::WithoutEnd => None,
        IterationCount::Fixed(_) if !kind.ends_the_game() => Some(kind),
        IterationCount::Fixed(count) => win_kind_at
            .is_some_and(|at| (1..=count).contains(&at))
            .then_some(kind),
    }
}
/// A confirmed loop cycle — its unbounded axes, win kind and breakability — as
/// [`detect_loop`] and `game::engine`'s offer producers mint it; `WaitingFor::LoopShortcut`
/// carries it to the players.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoopCertificate {
    /// The resource axes that grew (or, for a mill loop, shrank) each cycle — the
    /// unbounded resources, as named by [`ResourceVector::unbounded_components`].
    /// Non-empty on every certificate but a counted offer's, whose take repeats nothing without
    /// bound.
    pub unbounded: Vec<ResourceAxis>,
    /// The subset of `unbounded` the loop drives up, from the same `ResourceVector` derivation.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rising: Vec<ResourceAxis>,
    /// The classified win condition, derived from `unbounded`, or read from the reasons recorded
    /// in the winning repetition the confirmer performed (a counted offer, or a threshold offer
    /// whose performance wins); for an offer whose take the confirmer performed, `None` when that
    /// take does not end the game with its proposer the winner.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub win_kind: Option<WinKind>,
    /// CR 733.2a: the count whose take `win_kind` is the outcome of, for an outcome a smaller
    /// take does not reach; `None` for an outcome stated of the loop as a whole.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub win_kind_at: Option<u32>,
    /// CR 733.5 / CR 733.2b: whether NO living player has a meaningful priority action
    /// that could break the loop — the producer's own measurement, not a property of the
    /// cycle's contents. CR 733.5 is why that is the right question: no player can
    /// be forced to take an action that would end a loop, so a loop is unbreakable exactly
    /// when nobody HAS such an action to take voluntarily; CR 733.2b is the shortcut-side
    /// counterpart — the window in which another player would name a different choice.
    /// The detector cannot infer optionality from two states alone, so
    /// the caller (which drives the actions) supplies it.
    pub mandatory: bool,
    /// CR 110.1: non-recycled per-cycle remainder of battlefield permanents (the "+1
    /// untapped" seed), as `board_delta` measures it between the cycle's two boards; empty
    /// when the battlefield recurred exactly. NOT a `ResourceAxis` — concrete permanents.
    pub residual_board_delta: BoardDelta,
    /// CR 733.2a: the measured resource signature of ONE repetition, its scope saying whether a
    /// producer bounded the count with it ([`PeriodSignature::bounding`]).
    /// `None` for a multiplying period, a draw whose replay drew a random outcome, and every save
    /// written before this field existed — in which case a drive falls back to the recurrence
    /// disjunct. `skip_serializing_if` omits it when `None`.
    ///
    /// [`PeriodSignature::bounding`]: crate::analysis::resource::PeriodSignature::bounding
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub per_cycle: Option<crate::analysis::resource::PeriodSignature>,
    /// CR 733.2a: the objects one repetition names, by offer-frame identity; empty for a producer
    /// that states none and for every save written before this field existed.
    #[serde(
        default,
        skip_serializing_if = "crate::analysis::resource::PeriodObjects::is_empty"
    )]
    pub period_objects: crate::analysis::resource::PeriodObjects,
}

impl LoopCertificate {
    /// True iff `self.unbounded` is a superset of every axis in `expected`
    /// (order-independent). The corpus harness uses this: a certificate must name
    /// *at least* the combo's documented unbounded axis (it may legitimately name
    /// more — e.g. a lifelink ping loop is unbounded on *both* damage and life).
    pub fn covers(&self, expected: &[ResourceAxis]) -> bool {
        expected.iter().all(|e| self.unbounded.contains(e))
    }

    /// CR 704.5a + CR 704.5c: whether the confirmed loop drives `seat` toward a loss — its life
    /// is an unbounded axis that FALLS, or its poison one that rises. Read off the certificate's
    /// own axes ([`LoopCertificate::unbounded`] and [`LoopCertificate::rising`]), so a consumer
    /// asks this rather than re-deriving which axes are losses.
    pub fn drives_toward_a_loss(&self, seat: PlayerId) -> bool {
        let falls =
            |axis: &ResourceAxis| self.unbounded.contains(axis) && !self.rising.contains(axis);
        falls(&ResourceAxis::Life(seat)) || self.rising.contains(&ResourceAxis::Poison(seat))
    }
}

/// CR 733.2a: the fixed count an offer states its take performs, where declaring it is an answer
/// the proposer can give — `None` for an offer whose `Fixed` suggestion is no such statement.
///
/// Three offers state one. A BOUNDED offer
/// ([`is_bounded`](crate::analysis::decision_template::ShortcutDecisionSchema::is_bounded))
/// measured a CR 704 threshold, and its suggestion is the count its take drives. A LETHAL DRAIN STATED AT A
/// FIXED COUNT — an offer whose certificate classifies a CR 704.5a / CR 704.5c drain but names no
/// winner, because the crossing lies past what one take can drive — states the repetitions that
/// do fit as its count, and that count is its whole promise: it measured no threshold, which is
/// why the schema's `measured_repetition_bound` stays empty, and it crosses nothing.
/// A DRAW OFFER NAMING A COUNT — an offer naming no winner whose certificate classifies no win —
/// states the take it names, which stops where a card it shows its proposer or an outcome it
/// draws leaves the rest unpredictable (CR 733.2a).
/// The rules threshold and the offered count are separate answers, and this reads only the
/// second.
///
/// Every other `Fixed` suggestion — an advantage offer's capacity-valued seed — is not stated as
/// a take of its own, so it answers `None`.
pub fn offered_fixed_count(
    schema: &crate::analysis::decision_template::ShortcutDecisionSchema,
    predicted_winner: Option<PlayerId>,
    certificate: &LoopCertificate,
) -> Option<u32> {
    let IterationCount::Fixed(count) = schema.iteration_count else {
        return None;
    };
    let lethal_drain = matches!(
        certificate.win_kind,
        Some(WinKind::LethalDamage | WinKind::PoisonLoss)
    );
    let draw = certificate.win_kind.is_none();
    (schema.is_bounded() || (predicted_winner.is_none() && (lethal_drain || draw))).then_some(count)
}

/// CR 733.2a: whether an offer can take no positive count and proves no predictable outcome —
/// unmeasured headroom, no signature a producer bounded the count with, no confirmed period, and
/// a fixed count.
pub(crate) fn offer_proves_no_count(
    schema: &crate::analysis::decision_template::ShortcutDecisionSchema,
    certificate: &LoopCertificate,
    period: &crate::game::period_confirm::ConfirmedPeriod,
) -> bool {
    schema.headroom == crate::analysis::decision_template::RepresentableHeadroom::Unmeasured
        && certificate
            .per_cycle
            .as_ref()
            .and_then(crate::analysis::resource::PeriodSignature::bounding)
            .is_none()
        && period.is_empty()
        && schema.iteration_count != IterationCount::WithoutEnd
}

/// CR 733.2a: whether a counted take of an offer performs, or why none does.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum CountedTake {
    /// A declared or shortened count drives that many repetitions.
    #[default]
    Performs,
    /// No count above zero is taken, for this cause.
    Unperformable(UnperformableCause),
}

/// Why no counted take of an offer performs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum UnperformableCause {
    /// CR 733.2c: each repetition makes a game choice no declaration of the offer contains.
    UncontainedChoice,
}

impl CountedTake {
    pub fn is_performs(&self) -> bool {
        *self == Self::Performs
    }

    /// The cause that refuses `cycles` repetitions, if one does; zero repetitions drive nothing.
    pub fn refusal(self, cycles: u32) -> Option<UnperformableCause> {
        match self {
            Self::Performs => None,
            Self::Unperformable(cause) => (cycles > 0).then_some(cause),
        }
    }

    /// This take, naming the choice when `profile` holds a game choice no template-less
    /// declaration contains.
    pub(crate) fn naming_the_choice(
        self,
        profile: &crate::types::game_state::LoopDecisionProfile,
    ) -> Self {
        use crate::types::game_state::LoopDecision;
        let holds_choice = profile.holds_unproven_option()
            || profile.members.iter().any(|member| match member {
                LoopDecision::Continuing | LoopDecision::Optional | LoopDecision::Decision => true,
                LoopDecision::Outs | LoopDecision::Random | LoopDecision::Unproven(_) => false,
            });
        if holds_choice {
            Self::Unperformable(UnperformableCause::UncontainedChoice)
        } else {
            self
        }
    }
}

impl UnperformableCause {
    pub fn reason(self) -> &'static str {
        match self {
            Self::UncontainedChoice => {
                "CR 733.2a: the proposal contains no choice its repetitions make"
            }
        }
    }
}

/// CR 733.2a: the log/display summary a `WaitingFor::RespondToShortcut` carries to each
/// responding opponent — "the player with priority suggests repeating this loop N times".
///
/// Every field EXCEPT [`ShortcutProposal::template`] and
/// [`ShortcutProposal::published_declaration`] is derived from public board state (the confirmed
/// certificate + the proposer's declared count). Those two are NOT: each is a `DecisionTemplate`
/// moved here by `game::engine::handle_declare_shortcut`, and their pins can name objects in
/// hidden zones. It is redacted per viewer in
/// `game::visibility::filter_state_for_viewer` through the shared `pins_name_hidden_source`
/// authority — all-or-nothing per CR 733.2b, the whole template is dropped and never trimmed.
/// The blanket "no hidden information to redact" this doc used to claim is exactly what let
/// this carrier drift from the `WaitingFor::LoopShortcut` offer it is copied from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShortcutProposal {
    /// CR 733.2a: the player with priority who proposed the shortcut. This is separate from
    /// `predicted_winner`: a player may propose a shortcut whose deterministic outcome wins
    /// the game for another player.
    pub proposer: PlayerId,
    /// The determinate winner measured when the offer was created. `None` represents an
    /// advantage-only object-growth offer, which may be materialized but cannot be crowned.
    pub predicted_winner: Option<PlayerId>,
    /// CR 733.1b: how many times to repeat before stopping.
    pub count: IterationCount,
    /// The confirmed unbounded axes (from the certificate) — display only.
    pub unbounded: Vec<ResourceAxis>,
    /// The certificate's `rising`, copied at the mint.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rising: Vec<ResourceAxis>,
    /// How the loop wins (from the certificate) — display only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub win_kind: Option<WinKind>,
    /// The count `win_kind` is decided at, copied off the certificate: the repetition at which the
    /// offer's game-ending outcome lands (any `win_kind` for which [`WinKind::ends_the_game`]
    /// holds), where the offer proved one. A fixed count past it names repetitions after the game
    /// has ended, so [`ShortcutProposal::shortening_places`] admits only places before it, and
    /// [`outcome_at_ending`] states a game-ending outcome only for a count that reaches it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub win_kind_at: Option<u32>,
    /// PR-7 Phase 4b: an optional CR 733.2a decision template pinning the loop's
    /// free choices for `IterationCount::Fixed(N)` finite materialization. `None`
    /// for a choice-free drain.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub template: Option<DecisionTemplate>,
    /// CR 733.2a: copied verbatim off the confirmed certificate so the drive reads ONE
    /// authority for what a conformant cycle looks like. `None` for every offer whose
    /// producer states no per-period signature (see [`LoopCertificate::per_cycle`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub per_cycle: Option<crate::analysis::resource::PeriodSignature>,
    /// CR 733.2b/c: the responder whose named place is this proposal's current ending point.
    /// CR 733.2b makes the place they named "the new ending point of the proposed sequence",
    /// and CR 733.2c's third sentence owes the different game choice to the player who then
    /// has priority — so this is the seat that obligation belongs to.
    ///
    /// `None` is "nobody has shortened", the state every mint writes. A later shortening
    /// OVERWRITES it, because the last named place is the ending point and its namer is who
    /// then has priority; an `Accept` neither sets nor clears it, because an `Accept` names no
    /// place. Two consumers read it, and naming both here is why neither restates the rule:
    /// `game::engine`'s ending-seat authority, and its fixed materializer's display write — a
    /// take a responder shortened writes no `∞` mark, because a shortening declines the
    /// unbounded advance (CR 733.2b).
    ///
    /// A seat identity is public board state, so this carries no redaction seam of its own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shortened_by: Option<PlayerId>,
    /// The counted take of the offer this proposal was declared against, copied off it.
    #[serde(default, skip_serializing_if = "CountedTake::is_performs")]
    pub counted_take: CountedTake,
    /// CR 733.2a: the confirmed period of the offer this proposal was declared against, copied
    /// off it; stripped for every viewer.
    #[serde(
        default,
        skip_serializing_if = "crate::game::period_confirm::ConfirmedPeriod::is_empty"
    )]
    pub period: crate::game::period_confirm::ConfirmedPeriod,
    /// CR 603.3d + CR 601.2c: the offer's `ShortcutDecisionSchema::leading_aims`, copied at declare
    /// so a responder's preview splits the declaration by the lead the proposer's preview used.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub leading_aims: Vec<(crate::analysis::decision_template::DecisionSlot, PlayerId)>,
    /// CR 733.2a: the highest count an accept may legally specify against this offer, derived at
    /// declare from `ShortcutDecisionSchema::deliverable_capacity` under the declared schedule, so
    /// the proposal carries the same resource and representability proof across declaration,
    /// response, restore, and settlement.
    ///
    /// `None` is a proposal that carries NO proof — a save written before the field existed —
    /// and is never read as the engine budget: checked restore refuses it
    /// (`types::game_state::reject_unproved_shortcut_proposal`) and the drivability gate drives
    /// nothing against it. Only `Some(n)` with `1..=MAX_SHORTCUT_CYCLES` is a proved capacity.
    #[serde(default)]
    pub deliverable_capacity: Option<u32>,
    /// CR 733.2a: the declaration the offer PUBLISHED — `game::engine::build_bounded_declaration`'s
    /// validated output, copied off the offer at declare — beside `template`, the declaration the
    /// drive replays. The two differ wherever the declarer overrode the published aim, and
    /// `game::engine::shortcut_consumption_bound` hands each to the charge authority in its own
    /// role. An input to that re-derivation, never a prediction.
    ///
    /// `None` for an offer that published no declaration and for a save written before this field
    /// existed. The seam does not stand `template` in for it: the charge authority answers an
    /// absent observation on its refusing side in both bound directions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub published_declaration: Option<DecisionTemplate>,
}

impl ShortcutProposal {
    /// CR 733.2a: the count ceiling the DRIVE enforces for this proposal, read by the
    /// consumption-time bound and the drivability gate. Never the published range: the engine's
    /// budget is not a rule, so `shortening_places` keeps a restored proposal's own ends and the
    /// reducer alone refuses a place the board cannot take.
    ///
    /// Returns `None` if the proposal carries no proved capacity: an absent one (a save written
    /// before the field existed), zero, or one past the engine maximum. An absent capacity is
    /// never defaulted to the budget — the capacity comes from the offer's
    /// `ShortcutDecisionSchema` at declare time, not from a fallback.
    pub fn effective_deliverable_capacity(&self) -> Option<u32> {
        let min = if self.count == IterationCount::WithoutEnd {
            0
        } else {
            1
        };
        self.deliverable_capacity.filter(|&capacity| {
            (min..=crate::game::engine::MAX_SHORTCUT_CYCLES).contains(&capacity)
        })
    }

    /// CR 733.2b: every place a responder may name to shorten this proposal — "a place where
    /// they will make a game choice that's different than what's been proposed". A place at or
    /// past the proposed count names no such choice, so the range ends one below the count.
    ///
    /// A proposal of zero repetitions offers nothing to diverge from, and that is a value of the
    /// return type rather than an error: the empty range's floor sits above its ceiling, and
    /// `contains` refuses every place against it, zero included.
    pub fn shortening_places(&self) -> std::ops::RangeInclusive<u32> {
        let places = match self.count {
            // CR 733.2b: the sequence ends at its count or at the repetition where the offer's
            // game-ending outcome lands (`win_kind_at`), whichever comes first — the drive ends
            // the game there — so a place at or past either names nothing inside it.
            IterationCount::Fixed(iterations) => self
                .win_kind_at
                .map_or(iterations, |crossing| iterations.min(crossing))
                .checked_sub(1)
                .map_or(std::ops::RangeInclusive::new(1, 0), |last| 0..=last),
            // CR 733.2b: a proposal with no ending point has no place past its end.
            IterationCount::WithoutEnd => 0..=u32::MAX,
        };
        // CR 733.2a: a counted take that performs no repetition leaves place 0 the only place.
        match self.counted_take.refusal(1) {
            Some(_) => *places.start()..=0,
            None => places,
        }
    }
}

/// CR 733.2b/c: an opponent's answer to a proposed loop shortcut. `Accept` lets the
/// shortcut proceed; `Shorten` names an earlier stopping point.
///
/// CR 733.2b lets a shortening player name the PLACE now and the choice later — "the player
/// doesn't need to specify at this time what the new choice will be" — which is why `Shorten`
/// carries `at_iteration` and no choice payload.
///
/// `at_iteration` is a partial-advance instruction, not a stop signal: the named place becomes
/// the proposal's count, the poll runs on to the last player, and the shortcut is then taken to
/// that place (CR 733.2c). `ShortcutProposal::shortened_by` carries whose place it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum ShortcutResponse {
    /// CR 733.2c: this player agrees to take the shortcut.
    Accept,
    /// CR 733.2b: this player names an earlier ending point (`at_iteration` cycles in).
    Shorten { at_iteration: u32 },
}

/// Engine A's primary offline classification entry point.
///
/// Given the game state at the **start** and **end** of one candidate loop cycle
/// plus the per-cycle [`ResourceVector`] `delta` (typically from
/// [`crate::analysis::LoopProbe::iteration_delta`]), confirm whether the cycle is
/// an infinite net-progress loop and, if so, classify it.
///
/// Returns `Some(LoopCertificate)` iff **both**:
/// 1. [`loop_states_equal_modulo_resources`] holds between `cycle_start` and
///    `cycle_end` (same board, resources may differ), or the object-growth or counter-growth
///    cover admits the pair, and
/// 2. `delta.net_progress_for(controller)` holds (≥1 axis grows without bound, no mana color
///    falls, and the controller's own life does not fall).
///
/// Otherwise returns `None`. The `controller` and `mandatory` flags are both
/// caller-supplied facts the detector cannot infer from two states alone:
/// `controller` is the loop's controlling player (so only *their* life
/// may not fall and an opponent's life or library loss reads as progress, and
/// the win classifier can tell an opponent loss from self-mill/lifegain), and
/// `mandatory` records whether no living player had a meaningful priority action that
/// could break the loop (CR 733.5). The
/// caller, which drove the actions, knows both.
pub fn detect_loop(
    cycle_start: &GameState,
    cycle_end: &GameState,
    delta: &ResourceVector,
    controller: PlayerId,
    mandatory: bool,
) -> Option<LoopCertificate> {
    // CR 733.2a: the board must have returned to an identical configuration
    // modulo the monotone resources — OR covered it by pure inert object growth
    // (PR-7 Phase 4a offline object-growth cover; the residual `board_delta` below
    // lights up with the grown permanents when this arm fires). This is the OFFLINE
    // classifier only — no live/reducer path.
    if !(loop_states_equal_modulo_resources(cycle_start, cycle_end)
        || crate::analysis::resource::loop_states_cover_modulo_object_growth(
            cycle_start,
            cycle_end,
        )
        // CR 122.1 + CR 733.2a: OR covered by pure preserved-`Generic` counter
        // growth (the proliferate/charge Pentad Prism, burden The One Ring shape).
        // Offline Advantage certification only — this seam never crowns a GameOver.
        || crate::analysis::resource::loop_states_cover_modulo_counter_growth(
            cycle_start,
            cycle_end,
        ))
    {
        return None;
    }
    // CR 733.2a: and a resource must have strictly advanced with no
    // player's mana falling and the controller's life not falling — otherwise
    // nothing goes unbounded. This is controller-aware (see `net_progress_for`):
    // PR-0's `ResourceVector::is_net_progress` treats *any* player's life
    // going negative as disqualifying, which is correct for a self-sustainability
    // question but wrongly rejects a damage/drain/mill loop whose entire point is
    // to drive an OPPONENT's life or library down. The caller supplies the loop's
    // `controller`, so the life constraint is scoped to that player and an
    // opponent's life or library loss is treated as progress.
    if !delta.net_progress_for(controller) {
        return None;
    }

    let unbounded = delta.unbounded_axes_for(controller);
    // `is_progress` guarantees ≥1 unbounded axis, but guard the empty case
    // defensively so a returned certificate always names ≥1 axis.
    if unbounded.is_empty() {
        return None;
    }

    let win_kind = Some(classify_win_kind(controller, delta, Some(cycle_end)));
    Some(LoopCertificate {
        unbounded,
        rising: delta.rising_unbounded_axes_for(controller, cycle_end),
        win_kind,
        win_kind_at: None,
        mandatory,
        // Computed rather than defaulted, so a growth cover's added permanents appear in the
        // residual and an exact recurrence's residual is empty.
        residual_board_delta: crate::analysis::resource::board_delta(cycle_start, cycle_end),
        // CR 733.2a: `detect_loop` states no CR 704 repetition bound, so it publishes no
        // per-period signature either.
        per_cycle: None,
        period_objects: Default::default(),
    })
}

/// CR 733.2a + CR 704.5a: the reducer's winner test over a replayed frame and the live board.
///
/// Given a frame whose board `cycle_end` repeats (modulo monotone resources AND the
/// volatile stack id, see [`crate::analysis::resource::project_out_resources`]) or covers by
/// growth, decide whether every living player but one loses life or gains poison each cycle
/// toward a determinate loss and, if so, name the one who does not.
/// Returns `None` unless the outcome is unambiguous.
///
/// The caller passes the LIVE (raw) reducer state as
/// `cycle_end` so the SBA-layer can't-lose/can't-win firewall sees real
/// `transient_continuous_effects` and is not perturbed by `normalize_for_loop`'s
/// `layers_dirty = full()`. `cycle_start` is a prior NORMALIZED window snapshot; the
/// caller-measured per-cycle `delta` is the `snapshot`/`delta` difference between
/// them.
///
/// Every `BTreeMap` read uses `.get(&k).copied().unwrap_or(0)` — `map_delta` drops
/// zero-delta keys, so an unchanged axis is ABSENT and `[]` would panic in the live
/// reducer.
pub(crate) fn live_mandatory_loop_winner(
    cycle_start: &GameState,
    cycle_end: &GameState,
    delta: &ResourceVector,
) -> Option<PlayerId> {
    // CR 104.1: the living players (not eliminated).
    let living: Vec<PlayerId> = cycle_end
        .players
        .iter()
        .filter(|p| !p.is_eliminated)
        .map(|p| p.id)
        .collect();
    // Need at least one opponent to force a loss on.
    if living.len() < 2 {
        return None;
    }

    // CR 704.5a (life ≤ 0) OR CR 704.5c / CR 704.6b (poison → its configured threshold):
    // partition living into strict fallers vs. non-fallers. A player whose life is draining
    // OR whose poison is accumulating each cycle extrapolates to a loss. Delta-based (not
    // the absolute SBA threshold): the loop works on per-cycle deltas + extrapolation.
    // Exactly one non-faller is the sole survivor candidate; since fallers/non-fallers
    // partition `living`, that single non-faller condition IS "every other living player
    // falls" (CR 104.2a).
    let fallers: Vec<PlayerId> = living
        .iter()
        .copied()
        .filter(|p| {
            delta.life.get(p).copied().unwrap_or(0) < 0
                || delta.poison.get(p).copied().unwrap_or(0) > 0
        })
        .collect();
    let nonfallers: Vec<PlayerId> = living
        .iter()
        .copied()
        .filter(|p| !fallers.contains(p))
        .collect();
    if nonfallers.len() != 1 {
        return None;
    }
    let winner = nonfallers[0];

    // Second-loss-path firewall (life axis only), over ALL living players — keep the
    // 2p behavior generalized to the pod. CR 704.5b / CR 121.4: any library loss is a
    // second determinate-loss path.
    if living
        .iter()
        .any(|p| delta.library_delta.get(p).copied().unwrap_or(0) < 0)
    {
        return None;
    }
    // CR 704.5c: poison is now per-victim (delta.poison) and handled by the faller
    // partition (G-7) — a player whose poison rises IS a faller, and a rising poison on
    // the winner would make the winner a faller (so it can't be the sole non-faller).
    // The former aggregate-poison firewall (unattributable → conservative None) is
    // superseded and removed.

    // CR 101.2 firewalls, generalized. CR 104.3b + CR 101.2: NO faller may be a player
    // who can't lose the game (Platinum Angel). CR 704.5a: a faller whose life drains may
    // not be one who survives 0 life either (Phyrexian Unlife); that exemption does not
    // save a faller who only gains poison (CR 704.5c). CR 104.2b + CR 101.2: the winner can't
    // be named if they can't win (Abyssal Persecutor). Evaluated on the LIVE
    // `cycle_end` so static effects see the real board.
    if fallers.iter().any(|&p| {
        crate::game::sba::player_has_cant_lose(cycle_end, p)
            || (delta.life.get(&p).copied().unwrap_or(0) < 0
                && crate::game::sba::player_survives_zero_life(cycle_end, p))
    }) {
        return None;
    }
    if crate::game::static_abilities::player_has_cant_win(cycle_end, winner) {
        return None;
    }

    // CR 733.2a board-recurrence gate: constant-depth exact recurrence OR a
    // growing-cascade covering pair (the ≥3p fan-out grows the stack without bound,
    // so the exact-depth equality never matches — the coverability path is required).
    //
    // DELIBERATE NON-WIRING (Residual B): `loop_states_cover_modulo_counter_growth`
    // is intentionally NOT a disjunct here. This is a GameOver-capable winner path,
    // and it is unreachable for a pure charge/burden growth loop anyway — such a
    // loop has no life/poison faller, so the `nonfallers.len() != 1` gate above
    // early-returns `None` before this recurrence gate is ever consulted. Adding the
    // disjunct here would be dead code today AND a soundness hazard tomorrow (it
    // would be the seam a future counter-growth loop that ALSO carries a life-faller
    // could ride into a GameOver).
    if !(loop_states_equal_modulo_resources(cycle_start, cycle_end)
        || loop_states_cover_modulo_growth(cycle_start, cycle_end))
    {
        return None;
    }

    // CR 733.2a: net progress for the winner (≥1 unbounded axis, no player's
    // mana falls, the winner's own life does not fall). Replaces the former `detect_loop(...)`
    // delegation, which re-ran only the exact-depth equality and would reject the
    // growing-cascade board the gate above just accepted.
    //
    // The measured per-cycle drain is a LOWER BOUND on the actual drain rate: it is
    // at least the delta observed between the two compared frames. A super-critical
    // (μ>1) cascade only ACCELERATES from here — each cycle spawns more drain than
    // the last — so proving progress on the measured floor is sufficient; the real
    // trajectory reaches lethal no later than the linear extrapolation implies.
    if !delta.net_progress_for(winner) {
        return None;
    }
    // CR 704.5a + CR 704.5c: the live shortcut needs an opponent's life or poison loss axis,
    // never a pure advantage engine or mill.
    // CR 102.3: a teammate is no opponent.
    // CR 104.2a (unmodified by range): win classification answers "who are
    // the opponents" globally, so it reads the unlimited hatch, never the
    // range-gated authority.
    let opponents = crate::game::players::opponents_unlimited(cycle_end, winner);
    let is_opponent = |pid: PlayerId| opponents.contains(&pid);
    if !(opponent_loses_along(&is_opponent, &delta.life, -1)
        || opponent_loses_along(&is_opponent, &delta.poison, 1))
    {
        return None;
    }

    // R5-B2 simultaneity floor (CR 704.3 / CR 800.4a / CR 104.2a): with ≥2 fallers,
    // require EQUAL per-cycle life deltas so all fallers cross lethal in the SAME
    // resolution's CR 704.3 SBA batch — then the sole CR 104.2a elimination is
    // terminal and no post-CR-800.4a continuation is ever modeled. The seam adds the
    // complementary per-frame pairwise-equality check ([`fallers_lives_pairwise_equal`]).
    // `fallers.len() == 1` needs no gate: the sole opponent's elimination IS the
    // terminal event.
    if fallers.len() >= 2 {
        let first = delta.life.get(&fallers[0]).copied().unwrap_or(0);
        if fallers
            .iter()
            .any(|p| delta.life.get(p).copied().unwrap_or(0) != first)
        {
            return None;
        }
        // CR 704.3 poison simultaneity: all poison-fallers must cross their configured
        // poison-loss threshold in the SAME SBA batch. Require BOTH equal per-cycle poison
        // delta AND equal ABSOLUTE poison at cycle_end — equal-absolute alone is a
        // fail-open (differing deltas with equal current totals cross at different future
        // cycles); equal-delta alone is a fail-open (equal +1/cycle from staggered starts).
        // Staggered on either axis ⇒ fail-safe None. This also rejects mixed life+poison
        // pods (a life-faller has poison 0, a poison-faller has poison>0 → unequal → None).
        // Unlike the life arm, poison is monotone (proliferate only adds), so no
        // intra-cycle dip check is needed (contrast `winner_life_never_dips`, which stays
        // life-only).
        let first_pd = delta.poison.get(&fallers[0]).copied().unwrap_or(0);
        if fallers
            .iter()
            .any(|p| delta.poison.get(p).copied().unwrap_or(0) != first_pd)
        {
            return None;
        }
        let poison_at = |p: &PlayerId| {
            cycle_end
                .players
                .iter()
                .find(|q| q.id == *p)
                .map_or(0, |q| q.poison_counters as i64)
        };
        let first_pois = poison_at(&fallers[0]);
        if fallers.iter().any(|p| poison_at(p) != first_pois) {
            return None;
        }
    }
    Some(winner)
}

/// CR 704.5a + CR 104.4a: the loop's winner (the sole strict non-faller) must never
/// dip below its prior life at ANY frame it is handed. Named for the winner,
/// NOT the loop's controller: a mandatory-loop trigger can be controlled by a faller,
/// so the controller is not necessarily the player this guard protects — the winner
/// (the one non-faller) is. A transient intra-cycle dip that recovers to a
/// non-negative NET delta would still kill the winner via the CR 704.5a SBA at low
/// absolute life before the extrapolated win — a net-delta check cannot see it.
/// So the guard requires `life[winner]` non-decreasing across the matched window (prior
/// frame → every subsequent frame → the live state). A winner never draws from an
/// empty library here: `live_mandatory_loop_winner` refuses a cycle in which any living
/// player's library shrinks.
pub(crate) fn winner_life_never_dips(frames: &[&GameState], winner: PlayerId) -> bool {
    let mut prev: Option<i32> = None;
    for frame in frames {
        let Some(life) = frame
            .players
            .iter()
            .find(|p| p.id == winner)
            .map(|p| p.life)
        else {
            continue;
        };
        if prev.is_some_and(|p| life < p) {
            return false;
        }
        prev = Some(life);
    }
    true
}

/// CR 704.3 (one SBA batch) + CR 800.4a + CR 104.2a: the R5-B2 simultaneity floor,
/// seam half. With ≥2 fallers, every faller's `player.life` must be pairwise-equal at
/// EVERY frame (incl. the live state); combined with the predicate's equal
/// per-cycle deltas, all fallers stay pairwise-equal at every extrapolated frame and
/// therefore cross lethal in the SAME resolution's CR 704.3 SBA batch. The single
/// CR 104.2a elimination is then terminal ("happens immediately and overrides all
/// effects"), so CR 800.4a's machinery-removal side effects occur only after the game
/// is already decided — zero post-death continuation to model. Staggered-life games
/// become fail-safe FALSE NEGATIVES. Only meaningful for `fallers.len() >= 2`.
pub(crate) fn fallers_lives_pairwise_equal(frames: &[&GameState], fallers: &[PlayerId]) -> bool {
    frames.iter().all(|frame| {
        let lives: Vec<i32> = fallers
            .iter()
            .filter_map(|&fp| frame.players.iter().find(|p| p.id == fp).map(|p| p.life))
            .collect();
        lives.windows(2).all(|w| w[0] == w[1])
    })
}

/// CR 704.5a / CR 704.5c: whether `axis` moves a player `is_opponent` names toward a loss,
/// `sign` being the losing direction (-1 for life, +1 for poison).
fn opponent_loses_along(
    is_opponent: &dyn Fn(PlayerId) -> bool,
    axis: &std::collections::BTreeMap<PlayerId, i64>,
    sign: i64,
) -> bool {
    axis.iter()
        .any(|(pid, &n)| sign * n > 0 && is_opponent(*pid))
}

/// Derive the [`WinKind`] from the measured per-cycle delta.
///
/// Classification is by the **most decisive** unbounded axis, in CR loss-priority
/// order: an opponent-lethal axis (life loss → CR 704.5a, poison → CR
/// 704.5c, decking → CR 104.3c/121.4, extra turns → CR 500.7) outranks a pure
/// advantage engine (mana/tokens/draw/…). A loop that pumps several axes is named
/// by the first loss condition it satisfies; if none, it is [`WinKind::Advantage`].
/// With a `state`, a loop that moves an opponent's life and poison together is named by
/// the axis whose threshold it crosses in fewer repetitions, or [`WinKind::ImmediateWin`] when
/// both fall in the same repetition.
///
/// `controller` distinguishes "an opponent" from the loop's controller: life loss from
/// / poison on / mill on a player who is *not* the loop's controller is an
/// opponent loss condition. With a `state`, the controller's teammates are no opponents
/// (CR 102.3), and each opponent's life and poison headroom is its loss pool's.
///
/// `state` supplies the library storage authority (`GameState::zone_storage_seat`).
/// With no state, each seat is its own storage.
pub(crate) fn classify_win_kind(
    controller: PlayerId,
    delta: &ResourceVector,
    state: Option<&GameState>,
) -> WinKind {
    // CR 102.3: a teammate is no opponent.
    // CR 104.2a (unmodified by range): win classification is global — the
    // unlimited hatch, never the range-gated authority.
    let is_opponent = |pid: PlayerId| match state {
        Some(state) => crate::game::players::opponents_unlimited(state, controller).contains(&pid),
        None => pid != controller,
    };
    // CR 704.5a: unbounded life *loss* from an opponent (drain loops report a
    // negative life delta on the victim) is lethal. A life *gain* on the
    // controller is advantage, not a win.
    if opponent_loses_along(&is_opponent, &delta.life, -1) {
        // CR 704.3 + CR 704.5a + CR 704.5c: whole repetitions order the thresholds; two in the
        // same final repetition are ordered only inside it, so neither axis names the win.
        // CR 704.6a + CR 704.6b: a team's thresholds are its pool's, moved by every member.
        let order = state.and_then(|state| {
            use crate::game::players::LossPool;
            let fewest = |axis: &std::collections::BTreeMap<PlayerId, i64>,
                          pool: fn(&GameState, PlayerId) -> Option<LossPool>,
                          sign: i64| {
                axis.keys()
                    .filter(|pid| is_opponent(**pid))
                    .filter_map(|pid| {
                        let pool = pool(state, *pid)?;
                        ResourceVector::narrowed_repetitions([(
                            pool.to_threshold - 1,
                            sign * pool.moved_by(axis),
                        )])
                    })
                    .min()
            };
            let life = fewest(&delta.life, LossPool::life, -1)?;
            let poison = fewest(&delta.poison, LossPool::poison, 1)?;
            Some(poison.cmp(&life))
        });
        return match order {
            Some(std::cmp::Ordering::Less) => WinKind::PoisonLoss,
            Some(std::cmp::Ordering::Equal) => WinKind::ImmediateWin,
            Some(std::cmp::Ordering::Greater) | None => WinKind::LethalDamage,
        };
    }
    // CR 704.5c: unbounded poison counters on an opponent.
    if opponent_loses_along(&is_opponent, &delta.poison, 1) {
        return WinKind::PoisonLoss;
    }
    // CR 104.3c / CR 121.4: an unbounded *downward* library delta on a player
    // other than the loop's controller is a mill/deck-out win. The controller
    // milling *themselves* is not a win, so require an opponent victim whose
    // library is not the controller's own (a shared pile draws for both).
    let library_holder =
        |seat: PlayerId| state.map_or(seat, |s| s.zone_storage_seat(Zone::Library, seat));
    if delta
        .library_delta
        .iter()
        .any(|(pid, &n)| n < 0 && library_holder(*pid) != library_holder(controller))
    {
        return WinKind::Decking;
    }
    // CR 500.7: an unbounded extra-turns loop wins by never yielding.
    if delta.extra_turns > 0 {
        return WinKind::ExtraTurns;
    }
    // Otherwise: a beneficial advantage engine (mana, tokens, draw, casts,
    // combats, generic triggers, +1/+1 or loyalty counters, death/ETB/LTB/sac
    // engines, or self-mill). The payoff that converts it to a win is a separate
    // card (CR 733.2a beneficial loop).
    WinKind::Advantage
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::resource::{CounterClass, ObjectClass, ResourceVector};
    use crate::game::game_object::GameObject;
    use crate::game::object_reads::Reader;
    use crate::types::card_type::CoreType;
    use crate::types::identifiers::{CardId, ObjectId};
    use crate::types::mana::{ManaType, ManaUnit};
    use crate::types::zones::Zone;

    fn pid(n: u8) -> PlayerId {
        PlayerId(n)
    }

    /// CR 733.2c: a target, card, may or several-option choice is one no template-less
    /// declaration contains.
    #[test]
    fn naming_the_choice_names_every_member_that_stands_for_a_game_choice() {
        use crate::analysis::decision_template::ChoicePoint;
        use crate::types::game_state::{LoopDecision as D, LoopDecisionProfile};
        let named = CountedTake::Unperformable(UnperformableCause::UncontainedChoice);
        for (members, expected) in [
            (vec![D::Continuing], named),
            (vec![D::Optional], named),
            (vec![D::Decision], named),
            (vec![D::Unproven(ChoicePoint::AnnouncedTarget)], named),
            (vec![D::Unproven(ChoicePoint::ResolutionSet)], named),
            (vec![D::Outs, D::Decision], named),
            (vec![D::Outs], CountedTake::Performs),
            (vec![D::Random], CountedTake::Performs),
            (vec![D::Outs, D::Random], CountedTake::Performs),
            (
                vec![D::Unproven(ChoicePoint::TriggerOrder)],
                CountedTake::Performs,
            ),
            (vec![], CountedTake::Performs),
        ] {
            let profile = LoopDecisionProfile {
                members: members.iter().copied().collect(),
            };
            assert_eq!(
                CountedTake::Performs.naming_the_choice(&profile),
                expected,
                "{members:?}"
            );
        }
    }

    /// CR 733.2c: a choice named before the every-option proof stays named, and the period
    /// unforced, under each of its outcomes.
    #[test]
    fn a_profile_naming_a_choice_names_one_under_every_proof() {
        use crate::analysis::decision_template::ChoicePoint;
        use crate::game::period_confirm::OptionProof;
        use crate::types::game_state::{LoopDecision as D, LoopDecisionProfile};
        let members = [
            D::Optional,
            D::Outs,
            D::Decision,
            D::Random,
            D::Unproven(ChoicePoint::AnnouncedTarget),
            D::Unproven(ChoicePoint::ResolutionSet),
            D::Unproven(ChoicePoint::TriggerOrder),
        ];
        let mut named = 0;
        for mask in 0u32..(1 << members.len()) {
            let raw = LoopDecisionProfile {
                members: members
                    .iter()
                    .enumerate()
                    .filter(|&(bit, _)| mask & (1 << bit) != 0)
                    .map(|(_, member)| *member)
                    .collect(),
            };
            if CountedTake::Performs.naming_the_choice(&raw).is_performs() {
                continue;
            }
            named += 1;
            for proof in [
                OptionProof::Continues,
                OptionProof::Ends,
                OptionProof::Undecided,
            ] {
                let resolved = raw.clone().with_option_proof(|| proof);
                assert!(!resolved.is_forced(), "{raw:?} {proof:?}");
                assert!(
                    !CountedTake::Performs
                        .naming_the_choice(&resolved)
                        .is_performs(),
                    "{raw:?} {proof:?} -> {resolved:?}"
                );
            }
        }
        assert!(named > 0, "reach: some member set names a choice");
    }

    fn battlefield_creature(state: &mut GameState, id: u64, controller: u8) -> ObjectId {
        let oid = ObjectId(id);
        let mut object = GameObject::new(
            oid,
            CardId(1),
            PlayerId(controller),
            "Walking Ballista".to_string(),
            Zone::Battlefield,
        );
        object.card_types.core_types = vec![CoreType::Artifact, CoreType::Creature];
        state.objects.insert(oid, object);
        state.battlefield.push_back(oid);
        oid
    }

    /// HELIOD + WALKING BALLISTA shape: same board, +1 damage to the opponent and
    /// +1 life to the controller each cycle. The certificate must confirm, name
    /// BOTH the damage and life axes (covers ⊇ {damage(opp)}), and classify
    /// `LethalDamage`. This is the canonical driving combo's expected certificate.
    #[test]
    fn detects_heliod_ballista_lethal_damage() {
        let mut start = GameState::new_two_player(7);
        battlefield_creature(&mut start, 500, 0);
        // Board returns identical each cycle (the +1/+1 counter is removed then
        // replaced); only damage/life moved.
        let end = start.clone();

        let mut delta = ResourceVector::default();
        delta.damage_dealt.insert(pid(1), 1); // 1 damage to opponent
        delta.life.insert(pid(1), -1); // CR 120.3a: the damage is life loss
        delta.life.insert(pid(0), 1); // 1 life gained (lifelink)

        let cert =
            detect_loop(&start, &end, &delta, pid(0), true).expect("net-progress loop confirmed");
        assert_eq!(cert.win_kind, Some(WinKind::LethalDamage));
        assert!(
            cert.covers(&[ResourceAxis::DamageDealt(pid(1))]),
            "certificate must name unbounded damage to the opponent"
        );
        assert!(cert.mandatory, "mandatory flag threaded through");
    }

    /// KILO + FREED + RELIC shape: mana net-zero, board identical, the only
    /// per-cycle progress is +1 proliferate trigger. The certificate must confirm
    /// from a *trigger* axis alone (a mana-only model would miss it) and classify
    /// `Advantage` (the proliferated counters are the eventual payoff, not a direct
    /// loss this cycle).
    #[test]
    fn detects_proliferate_loop_via_trigger_axis() {
        let mut start = GameState::new_two_player(7);
        battlefield_creature(&mut start, 500, 0);
        let end = start.clone();

        let mut delta = ResourceVector::default();
        // Mana net-zero (tapped for U, spent to untap) — no mana axis moves.
        *delta
            .generic_triggers
            .entry(crate::analysis::resource::TriggerKind::Proliferate)
            .or_insert(0) += 1;

        let cert =
            detect_loop(&start, &end, &delta, pid(0), false).expect("trigger-only loop confirmed");
        assert_eq!(cert.win_kind, Some(WinKind::Advantage));
        assert!(
            cert.covers(&[ResourceAxis::Trigger(
                crate::analysis::resource::TriggerKind::Proliferate
            )]),
            "certificate must name the proliferate trigger axis (mana is net-zero)"
        );
        assert!(
            !cert.mandatory,
            "proliferate is an optional {{U}} activation"
        );
    }

    /// A mill loop against the opponent must classify `Decking`, surfacing the
    /// negative library axis on the victim.
    #[test]
    fn detects_opponent_mill_as_decking() {
        let mut start = GameState::new_two_player(7);
        battlefield_creature(&mut start, 500, 0); // controller has the engine
        let end = start.clone();

        let mut delta = ResourceVector::default();
        delta.library_delta.insert(pid(1), -2); // opponent milled 2 each cycle

        let cert = detect_loop(&start, &end, &delta, pid(0), false).expect("mill loop confirmed");
        assert_eq!(cert.win_kind, Some(WinKind::Decking));
        assert!(cert.covers(&[ResourceAxis::LibraryDelta(pid(1))]));
    }

    /// A pure mana engine (the most common corpus family) classifies `Advantage`,
    /// not a win condition — the payoff is a separate card.
    #[test]
    fn detects_mana_engine_as_advantage() {
        let mut start = GameState::new_two_player(7);
        battlefield_creature(&mut start, 500, 0);
        let end = start.clone();

        let mut delta = ResourceVector::default();
        delta.mana.insert((pid(0), ManaType::Colorless), 1); // +1 colorless each cycle

        let cert = detect_loop(&start, &end, &delta, pid(0), false).expect("mana loop confirmed");
        assert_eq!(cert.win_kind, Some(WinKind::Advantage));
        assert!(cert.covers(&[ResourceAxis::Mana(pid(0), ManaType::Colorless)]));
    }

    /// An infinite-tokens loop classifies `Advantage`, naming the tokens axis.
    #[test]
    fn detects_token_engine_as_advantage() {
        let mut start = GameState::new_two_player(7);
        battlefield_creature(&mut start, 500, 0);
        let end = start.clone();

        let delta = ResourceVector {
            tokens_created: std::collections::BTreeMap::from([(pid(0), 1)]),
            ..Default::default()
        };

        let cert = detect_loop(&start, &end, &delta, pid(0), false).expect("token loop confirmed");
        assert_eq!(cert.win_kind, Some(WinKind::Advantage));
        assert!(cert.covers(&[ResourceAxis::TokensCreated]));
    }

    /// An infinite-poison loop classifies `PoisonLoss`.
    #[test]
    fn detects_poison_loop_as_poison_loss() {
        let mut start = GameState::new_two_player(7);
        battlefield_creature(&mut start, 500, 0);
        let end = start.clone();

        let mut delta = ResourceVector::default();
        // CR 704.5c: poison is now per-victim — discriminates G-9's live `delta.poison` read.
        delta.poison.insert(pid(1), 1);

        let cert = detect_loop(&start, &end, &delta, pid(0), false).expect("poison loop confirmed");
        assert_eq!(cert.win_kind, Some(WinKind::PoisonLoss));
    }

    /// An extra-turns loop classifies `ExtraTurns`.
    #[test]
    fn detects_extra_turns_loop() {
        let mut start = GameState::new_two_player(7);
        battlefield_creature(&mut start, 500, 0);
        let end = start.clone();

        let delta = ResourceVector {
            extra_turns: 1,
            ..Default::default()
        };

        let cert =
            detect_loop(&start, &end, &delta, pid(0), false).expect("extra-turns loop confirmed");
        assert_eq!(cert.win_kind, Some(WinKind::ExtraTurns));
        assert!(cert.covers(&[ResourceAxis::ExtraTurns]));
    }

    // ------------------------------------------------------------------
    // SOUNDNESS — no false positives. These are the revert-probe negatives:
    // each pins one of the two gates (board-equality, net-progress) so that
    // weakening either gate would wrongly emit a certificate.
    // ------------------------------------------------------------------

    /// SOUNDNESS: a genuine board change that is NOT a valid inert object-growth
    /// cover must yield NO certificate even with a positive resource delta.
    /// Reverting BOTH the `loop_states_equal_modulo_resources` gate AND the PR-7
    /// Phase 4a `loop_states_cover_modulo_object_growth` gate would wrongly confirm
    /// this. The extra permanent carries a `+1/+1` counter, so it is SBA-relevant
    /// (CR 704.5f) and therefore not churn-inert — the object-growth cover's
    /// inertness gate (CR 733.2a MAJOR-1) refuses to certify it, exactly as the
    /// constant-depth equality gate always did.
    #[test]
    fn soundness_board_change_yields_no_certificate() {
        let mut start = GameState::new_two_player(7);
        battlefield_creature(&mut start, 500, 0);
        let mut end = start.clone();
        let grown = battlefield_creature(&mut end, 501, 0); // board grew...
        end.objects
            .get_mut(&grown)
            .unwrap()
            .counters_mut(Reader::Outside)
            .insert(crate::types::counter::CounterType::Plus1Plus1, 1); // ...non-inert

        let mut delta = ResourceVector::default();
        delta.damage_dealt.insert(pid(1), 1);

        assert!(
            detect_loop(&start, &end, &delta, pid(0), true).is_none(),
            "a non-inert growing board is not a repeatable loop, even with +damage"
        );
    }

    /// PR-7 Phase 4a (detect_loop wiring, scope item 5): a valid INERT object-growth
    /// loop — the battlefield grows by one unobserved vanilla permanent per cycle
    /// while damage accrues monotonically — is now certified by the OFFLINE
    /// classifier, and the certificate's `residual_board_delta` lights up with the
    /// grown permanent (the fail-loud residual seam). Revert-failing: removing the
    /// `loop_states_cover_modulo_object_growth` arm from `detect_loop` flips this to
    /// `None` (the pre-4a behavior the soundness test above still pins for non-inert
    /// growth).
    #[test]
    fn object_growth_inert_loop_yields_certificate_with_residual() {
        let mut start = GameState::new_two_player(7);
        battlefield_creature(&mut start, 500, 0);
        let mut end = start.clone();
        battlefield_creature(&mut end, 501, 0); // +1 inert vanilla permanent, same class

        let mut delta = ResourceVector::default();
        delta.damage_dealt.insert(pid(1), 1); // monotone opponent-damage progress

        let cert = detect_loop(&start, &end, &delta, pid(0), true)
            .expect("inert object-growth + monotone damage must certify (4a offline cover)");
        assert_eq!(
            cert.residual_board_delta.added.len(),
            1,
            "the grown inert permanent must populate the residual board delta"
        );
        assert!(
            cert.residual_board_delta.removed.is_empty(),
            "pure growth removes nothing from the battlefield"
        );
    }

    /// SOUNDNESS: identical board but a *no-op* resource delta (nothing advanced)
    /// must yield NO certificate. Reverting the `is_net_progress` gate would
    /// wrongly confirm this (an idle pass-priority cycle is not a combo).
    #[test]
    fn soundness_no_progress_yields_no_certificate() {
        let mut start = GameState::new_two_player(7);
        battlefield_creature(&mut start, 500, 0);
        let end = start.clone();

        let delta = ResourceVector::default(); // nothing changed

        assert!(
            detect_loop(&start, &end, &delta, pid(0), true).is_none(),
            "an idle cycle with no resource progress is not a loop"
        );
    }

    /// SOUNDNESS: a cycle that NET-CONSUMES a consumed axis (spends more mana than
    /// it makes) is not sustainable and must yield NO certificate, even though
    /// some gained axis moved. Pins the `is_net_progress` consumed-axis rule.
    #[test]
    fn soundness_net_negative_mana_yields_no_certificate() {
        let mut start = GameState::new_two_player(7);
        let oid = battlefield_creature(&mut start, 500, 0);
        // Float some mana in `start` so `end` can show a net spend.
        start.players[0]
            .mana_pool
            .add(ManaUnit::new(ManaType::Blue, oid, false, Vec::new()));
        let end = start.clone();

        let mut delta = ResourceVector::default();
        delta.mana.insert((pid(0), ManaType::Blue), -1); // net spent 1 blue
        delta.tokens_created.insert(pid(0), 1); // ...to make a token

        assert!(
            detect_loop(&start, &end, &delta, pid(0), false).is_none(),
            "a loop that net-loses mana is not infinite, despite making a token"
        );
    }

    /// SOUNDNESS: the controller milling ITSELF is `Advantage` (self-mill engine),
    /// not `Decking` — only an opponent's deckout is a win. Pins the
    /// opponent-victim discrimination in `classify_win_kind`.
    #[test]
    fn self_mill_is_advantage_not_decking() {
        let mut start = GameState::new_two_player(7);
        battlefield_creature(&mut start, 500, 0); // player 0 controls the engine
        let end = start.clone();

        let mut delta = ResourceVector::default();
        delta.library_delta.insert(pid(0), -2); // player 0 mills THEMSELF

        let cert =
            detect_loop(&start, &end, &delta, pid(0), false).expect("self-mill is still a loop");
        assert_eq!(
            cert.win_kind,
            Some(WinKind::Advantage),
            "milling your own library is advantage, not a deck-out win"
        );
    }

    /// CR 104.3c: under a shared pile the controller draws from the pile it drains, so a
    /// cycle that empties it is self-mill from either seat; a per-seat library still decks
    /// the opponent.
    #[test]
    fn shared_pile_drain_is_advantage_per_seat_drain_is_decking() {
        let mut delta = ResourceVector::default();
        delta.library_delta.insert(pid(0), -2);
        delta.library_delta.insert(pid(1), -2);

        let dandan = GameState::new(crate::types::format::FormatConfig::dandan(), 2, 7);
        for controller in [pid(0), pid(1)] {
            assert_eq!(
                classify_win_kind(controller, &delta, Some(&dandan)),
                WinKind::Advantage,
                "shared pile, controller {controller:?}: draining the pile is not decking an opponent"
            );
        }

        let standard = GameState::new_two_player(7);
        assert_eq!(
            classify_win_kind(pid(0), &delta, Some(&standard)),
            WinKind::Decking,
            "reach: per-seat libraries, the opponent's library falls"
        );
        assert_eq!(
            classify_win_kind(pid(0), &delta, None),
            WinKind::Decking,
            "reach: stateless analysis reads each seat as its own library"
        );

        let mut start = dandan.clone();
        battlefield_creature(&mut start, 500, 0);
        let end = start.clone();
        let cert = detect_loop(&start, &end, &delta, pid(0), false)
            .expect("a pile-draining cycle is still a loop");
        assert_eq!(cert.win_kind, Some(WinKind::Advantage));
    }

    /// `covers` is a superset test: a certificate naming more axes than expected
    /// still covers, but one missing the expected axis does not.
    #[test]
    fn covers_is_superset_semantics() {
        let cert = LoopCertificate {
            unbounded: vec![
                ResourceAxis::DamageDealt(pid(1)),
                ResourceAxis::Life(pid(0)),
            ],
            rising: vec![
                ResourceAxis::DamageDealt(pid(1)),
                ResourceAxis::Life(pid(0)),
            ],
            win_kind: Some(WinKind::LethalDamage),
            win_kind_at: None,
            mandatory: true,
            residual_board_delta: BoardDelta::default(),
            per_cycle: None,
            period_objects: Default::default(),
        };
        assert!(cert.covers(&[ResourceAxis::DamageDealt(pid(1))]));
        assert!(cert.covers(&[
            ResourceAxis::DamageDealt(pid(1)),
            ResourceAxis::Life(pid(0))
        ]));
        assert!(!cert.covers(&[ResourceAxis::Counter(
            CounterClass::Loyalty,
            ObjectClass::Planeswalker
        )]));
    }

    /// A real `detect_loop` certificate over equal-board frames carries an EMPTY residual:
    /// the `board_delta` population seam returns empty on identical battlefields (a diff
    /// that wrongly reported the recycled objects would fail this).
    #[test]
    fn residual_empty_for_constant_depth() {
        let mut start = GameState::new_two_player(7);
        battlefield_creature(&mut start, 500, 0);
        let end = start.clone(); // identical board (the detect_loop equal-board gate)

        let mut delta = ResourceVector::default();
        delta.mana.insert((pid(0), ManaType::Colorless), 1); // +1 colorless each cycle — a confirmed mana loop

        let cert = detect_loop(&start, &end, &delta, pid(0), false).expect("mana loop confirmed");
        assert_eq!(
            cert.residual_board_delta,
            BoardDelta::default(),
            "an equal-board certificate carries an empty residual (Drift Correction 2)"
        );
    }

    /// FINDING 2 (CR 704.5a): the loop's `controller` is caller-supplied, NOT
    /// inferred from "who has a permanent on the battlefield". Here BOTH players
    /// control a permanent (the old `surviving_controllers` would include P1), but
    /// the drain victim is P1 and the caller passes `controller = P0`, so the
    /// negative life on P1 is an OPPONENT loss => `LethalDamage`.
    ///
    /// LOAD-BEARING PROOF: `classify_win_kind` is reachable here (same module), so
    /// we assert it directly. With the real controller (P0) the P1 life-loss is
    /// lethal; with the VICTIM as controller (P1) the same delta is self-life-loss
    /// and classifies `Advantage`. Reverting the explicit-controller param (back to
    /// battlefield-presence inference, which would include P1) would downgrade the
    /// `LethalDamage` assertion — the differing classification on the same delta is
    /// the discrimination.
    #[test]
    fn detect_loop_finding2_drain_uses_caller_controller_not_board_presence() {
        let mut start = GameState::new_two_player(7);
        battlefield_creature(&mut start, 500, 0); // P0 controls the engine
        battlefield_creature(&mut start, 600, 1); // P1 ALSO controls a permanent
        let end = start.clone();

        let mut delta = ResourceVector::default();
        delta.life.insert(pid(1), -1); // drain the opponent (P1)

        let cert = detect_loop(&start, &end, &delta, pid(0), true)
            .expect("opponent drain with controller=P0 is a confirmed lethal loop");
        assert_eq!(
            cert.win_kind,
            Some(WinKind::LethalDamage),
            "P1 life-loss with controller=P0 is an opponent loss, not self-advantage"
        );

        // LOAD-BEARING: same delta, victim-as-controller flips the classification.
        assert_eq!(
            classify_win_kind(pid(0), &delta, None),
            WinKind::LethalDamage,
            "real controller P0: P1 life-loss is lethal"
        );
        assert_eq!(
            classify_win_kind(pid(1), &delta, None),
            WinKind::Advantage,
            "victim-as-controller P1: own life-loss is not a win => Advantage (param is load-bearing)"
        );
    }

    /// FINDING 2 (CR 104.3c / CR 121.4): mill sibling of the drain test. BOTH
    /// players control a permanent; the milled victim is P1; caller passes
    /// `controller = P0`, so the negative library on P1 is an opponent deck-out =>
    /// `Decking`. Load-bearing: with P1 as controller it is self-mill => `Advantage`.
    #[test]
    fn detect_loop_finding2_mill_uses_caller_controller_not_board_presence() {
        let mut start = GameState::new_two_player(7);
        battlefield_creature(&mut start, 500, 0); // P0 controls the engine
        battlefield_creature(&mut start, 600, 1); // P1 ALSO controls a permanent
        let end = start.clone();

        let mut delta = ResourceVector::default();
        delta.library_delta.insert(pid(1), -2); // mill the opponent (P1)

        let cert = detect_loop(&start, &end, &delta, pid(0), false)
            .expect("opponent mill with controller=P0 is a confirmed decking loop");
        assert_eq!(cert.win_kind, Some(WinKind::Decking));
        assert!(cert.covers(&[ResourceAxis::LibraryDelta(pid(1))]));

        // LOAD-BEARING: same delta, victim-as-controller is self-mill => Advantage.
        assert_eq!(classify_win_kind(pid(0), &delta, None), WinKind::Decking);
        assert_eq!(
            classify_win_kind(pid(1), &delta, None),
            WinKind::Advantage,
            "self-mill (controller == victim) is advantage, not a deck-out win"
        );
    }

    fn two_headed_giant(seats: &[(usize, i32, u32)]) -> GameState {
        let mut state = GameState::new(
            crate::types::format::FormatConfig::two_headed_giant(),
            4,
            42,
        );
        for &(seat, life, poison) in seats {
            state.players[seat].life = life;
            state.players[seat].poison_counters = poison;
        }
        state
    }

    /// CR 704.6a + CR 704.6b: the opposing team's 1 + 12 life less 4 a repetition outlasts its
    /// 5 + 5 poison plus 2 a repetition, so the loop is a poison win; with no state the life
    /// axis names it.
    #[test]
    fn classify_win_kind_reads_a_teams_shared_thresholds() {
        use std::collections::BTreeMap;
        let state = two_headed_giant(&[(2, 1, 5), (3, 12, 5)]);
        let delta = ResourceVector {
            life: BTreeMap::from([(pid(2), -2), (pid(3), -2)]),
            poison: BTreeMap::from([(pid(2), 1), (pid(3), 1)]),
            ..ResourceVector::default()
        };
        assert_eq!(
            classify_win_kind(pid(0), &delta, Some(&state)),
            WinKind::PoisonLoss
        );
        assert_eq!(
            classify_win_kind(pid(0), &delta, None),
            WinKind::LethalDamage
        );
    }

    /// CR 102.3: the controller's teammate losing life is no opponent's loss.
    #[test]
    fn classify_win_kind_ignores_a_teammates_life() {
        use std::collections::BTreeMap;
        let state = two_headed_giant(&[(0, 5, 0), (1, 5, 0), (2, 15, 0), (3, 15, 0)]);
        let delta = ResourceVector {
            life: BTreeMap::from([(pid(1), -2)]),
            poison: BTreeMap::from([(pid(2), 1), (pid(3), 1)]),
            ..ResourceVector::default()
        };
        assert_eq!(
            classify_win_kind(pid(0), &delta, Some(&state)),
            WinKind::PoisonLoss
        );
    }

    /// FINDING (CR 704.5a): damage dealt to the loop's OWN controller is NOT a
    /// win — a player loses only when *they* reach 0 life, so lethal damage is a
    /// win only against an OPPONENT. A self-ping loop whose controller's life is
    /// offset (lifegain) pumps `damage_dealt[controller]` unbounded but kills no
    /// opponent; it is an advantage engine, mirroring self-mill (`Advantage`, not
    /// `Decking`) and self-life-loss (`Advantage`, not `LethalDamage`).
    ///
    /// WELL-FORMEDNESS: `unbounded_components` still surfaces
    /// `DamageDealt(controller)`, so `detect_loop` returns a `Some` certificate
    /// naming >=1 axis with `win_kind == Advantage` (a beneficial CR 733.2a loop),
    /// not `None` and not a panic.
    #[test]
    fn classify_win_kind_controller_only_damage_is_not_lethal() {
        // Controller-only damage (P0 pings ITSELF) => Advantage, NOT LethalDamage.
        let mut self_dmg = ResourceVector::default();
        self_dmg.damage_dealt.insert(pid(0), 1);
        assert_eq!(
            classify_win_kind(pid(0), &self_dmg, None),
            WinKind::Advantage,
            "damage to the loop's own controller is not a win (CR 704.5a): \
             a player loses only when THEY reach 0 life"
        );

        // Parallel opponent case (P0 controls, P1 is damaged) => still LethalDamage.
        let mut opp_dmg = ResourceVector::default();
        opp_dmg.damage_dealt.insert(pid(1), 1);
        opp_dmg.life.insert(pid(1), -1); // CR 120.3a: the damage is life loss
        assert_eq!(
            classify_win_kind(pid(0), &opp_dmg, None),
            WinKind::LethalDamage,
            "unbounded damage to an OPPONENT is still lethal (CR 704.5a)"
        );

        // WELL-FORMEDNESS: the controller-only-damage loop still produces a
        // well-formed certificate (DamageDealt(controller) axis named) classified
        // as the advantage engine it is — not None, not a false direct win.
        let mut start = GameState::new_two_player(7);
        battlefield_creature(&mut start, 500, 0);
        let end = start.clone();
        let cert = detect_loop(&start, &end, &self_dmg, pid(0), false)
            .expect("controller-only damage is still a confirmed (advantage) loop");
        assert_eq!(cert.win_kind, Some(WinKind::Advantage));
        assert!(
            cert.covers(&[ResourceAxis::DamageDealt(pid(0))]),
            "certificate names the controller's damage axis (the unbounded resource), \
             but classifies it as Advantage, not a win"
        );
    }

    // ------------------------------------------------------------------
    // live_mandatory_loop_winner (§8): the LIVE reducer coupling. Each test
    // injects a per-cycle delta into a modulo-equal (start == end.clone())
    // state, exactly as the existing detect_loop tests do.
    // ------------------------------------------------------------------

    /// Add a battlefield permanent controlled by `owner` carrying a `mode` static
    /// (CR 101.2 can't-lose / can't-win shape) affecting its controller ("You").
    fn add_cant_static(
        state: &mut GameState,
        owner: u8,
        id: u64,
        mode: crate::types::statics::StaticMode,
    ) {
        use crate::types::ability::{ControllerRef, StaticDefinition, TargetFilter, TypedFilter};
        let oid = ObjectId(id);
        let mut object = GameObject::new(
            oid,
            CardId(2),
            PlayerId(owner),
            "Platinum Angel".to_string(),
            Zone::Battlefield,
        );
        object
            .static_definitions
            .push(StaticDefinition::new(mode).affected(TargetFilter::Typed(
                TypedFilter::default().controller(ControllerRef::You),
            )));
        state.objects.insert(oid, object);
        state.battlefield.push_back(oid);
    }

    /// U1 POSITIVE: a clean single-opponent life-drain names the winner.
    #[test]
    fn live_winner_positive_life_drain() {
        let end = GameState::new_two_player(7);
        let start = end.clone();
        let mut delta = ResourceVector::default();
        delta.life.insert(pid(1), -1); // opponent drains
        delta.life.insert(pid(0), 1); // controller gains
        assert_eq!(
            live_mandatory_loop_winner(&start, &end, &delta),
            Some(pid(0)),
            "a single-opponent forced life-drain shortcuts to the winner"
        );
    }

    /// CR 704.3 + CR 704.5a + CR 704.5c: a drain that crosses life and poison in the same
    /// repetition is labelled `ImmediateWin` and still names its winner. Card-free because no
    /// printed board forms a mandatory loop crossing both axes in one repetition: proliferate is a
    /// choice (CR 701.34a); the nearest are Sanguine Bond + Exquisite Blood (mandatory, life only)
    /// and Kilo, Apogee Mind + Scheming Aspirant (both axes, optional).
    #[test]
    fn live_winner_life_and_poison_tie_keeps_its_winner() {
        let mut end = GameState::new_two_player(7);
        end.players[1].life = 18;
        end.players[1].poison_counters = 1;
        let start = end.clone();
        let mut delta = ResourceVector::default();
        delta.life.insert(pid(1), -2);
        delta.life.insert(pid(0), 2);
        delta.poison.insert(pid(1), 1);
        assert_eq!(
            classify_win_kind(pid(0), &delta, Some(&end)),
            WinKind::ImmediateWin
        );
        assert_eq!(
            live_mandatory_loop_winner(&start, &end, &delta),
            Some(pid(0))
        );
    }

    /// U2 SOUNDNESS (CR 704.5b): a dual-faller (opponent life ↓ AND a controller
    /// library ↓ — the Niv shape) is a SECOND determinate-loss path ⇒ None.
    /// Revert: dropping `any_library_loss` wrongly yields `Some(P0)`.
    #[test]
    fn live_winner_dual_faller_library_is_none() {
        let end = GameState::new_two_player(7);
        let start = end.clone();
        let mut delta = ResourceVector::default();
        delta.life.insert(pid(1), -1);
        delta.library_delta.insert(pid(0), -1); // controller mills itself too
        assert_eq!(
            live_mandatory_loop_winner(&start, &end, &delta),
            None,
            "opponent life-loss AND a library-loss is two loss paths — refuse to name a winner"
        );
    }

    /// U3 SOUNDNESS: a mutual drain (both players' life falls) has no single
    /// determinate loser ⇒ None (the single-faller guard rejects, and is_progress
    /// would reject the negative-life winner as a backstop).
    #[test]
    fn live_winner_mutual_drain_is_none() {
        let end = GameState::new_two_player(7);
        let start = end.clone();
        let mut delta = ResourceVector::default();
        delta.life.insert(pid(0), -1);
        delta.life.insert(pid(1), -1);
        assert_eq!(
            live_mandatory_loop_winner(&start, &end, &delta),
            None,
            "a mutual drain has no single determinate loser"
        );
    }

    /// U4: pure advantage (mana up, no life faller) is not a forced loss ⇒ None.
    #[test]
    fn live_winner_advantage_no_faller_is_none() {
        let end = GameState::new_two_player(7);
        let start = end.clone();
        let delta = ResourceVector {
            mana: std::collections::BTreeMap::from([((pid(0), ManaType::Colorless), 1)]),
            ..Default::default()
        };
        assert_eq!(live_mandatory_loop_winner(&start, &end, &delta), None);
    }

    /// U5 SOUNDNESS: a board change at cycle end (extra permanent) is not a
    /// repeating cycle ⇒ None even with a clean life-drain delta. `detect_loop`'s
    /// board-equality gate is load-bearing here.
    #[test]
    fn live_winner_board_change_is_none() {
        let mut end = GameState::new_two_player(7);
        let start = end.clone();
        battlefield_creature(&mut end, 900, 0); // board grew only at end
        let mut delta = ResourceVector::default();
        delta.life.insert(pid(1), -1);
        delta.life.insert(pid(0), 1);
        assert_eq!(
            live_mandatory_loop_winner(&start, &end, &delta),
            None,
            "a growing board is not a repeating cycle (detect_loop rejects)"
        );
    }

    /// U6 SOUNDNESS: a single faller with THREE living players is NOT an all-opponent
    /// drain — a bystander (P2, life delta 0) survives, so `nonfallers = {P0, P2}`
    /// (len 2 ≠ 1) ⇒ None. Revert: an "any-faller-wins" rewrite that ignores bystanders
    /// flips this to `Some(P0)`.
    #[test]
    fn live_winner_three_player_is_none() {
        let mut end = GameState::new_two_player(7);
        let mut p2 = end.players[1].clone();
        p2.id = pid(2);
        end.players.push(p2);
        let start = end.clone();
        let mut delta = ResourceVector::default();
        delta.life.insert(pid(1), -1);
        delta.life.insert(pid(0), 1);
        assert_eq!(
            live_mandatory_loop_winner(&start, &end, &delta),
            None,
            "a bystander that does not fall leaves two non-fallers, so there is no single winner"
        );
    }

    /// MP COMMANDER SAFETY (the load-bearing firewall): a 4-player table with a single
    /// faller (P1 drains, P0 gains) while P2 and P3 sit STATIC must NOT name a winner.
    /// This is the partial-net-progress drain — only one opponent is draining, the other
    /// two are untouched and alive — so `nonfallers` holds three players and the
    /// `nonfallers.len() != 1` gate returns `None`.
    ///
    /// REVERT-FAIL: delete the `nonfallers.len() != 1` gate in `live_mandatory_loop_winner`
    /// ⇒ the single-faller path names `Some(P0)` while P2/P3 live ⇒ this assertion flips.
    /// (Strengthens the 3-player `live_winner_three_player_is_none` to the 4-player
    /// commander count.)
    #[test]
    fn mp_partial_net_progress_drain_no_premature_gameover() {
        let mut end = GameState::new_two_player(7);
        for seat in 2..=3u8 {
            let mut p = end.players[1].clone();
            p.id = pid(seat);
            end.players.push(p);
        }
        assert_eq!(
            end.players.iter().filter(|p| !p.is_eliminated).count(),
            4,
            "fixture sanity: four living players"
        );
        let start = end.clone();
        let mut delta = ResourceVector::default();
        delta.life.insert(pid(1), -1); // ONLY P1 drains
        delta.life.insert(pid(0), 1); // P0 gains (the would-be winner)
                                      // P2 and P3 carry no delta entry ⇒ static (map_delta drops zero-delta keys).
        assert_eq!(
            live_mandatory_loop_winner(&start, &end, &delta),
            None,
            "a 4-player single-faller must not shortcut to a winner while P2/P3 are alive"
        );
    }

    /// T2 (CR 704.5c, G-7 faller generalization): a board-equal cycle whose ONLY loss
    /// axis is rising poison on opponent P1 names P0 the winner — proving the faller
    /// partition now recognizes poison, not just life. Revert-probe: drop the
    /// `|| delta.poison > 0` faller term (G-7) ⇒ fallers = {} ⇒ nonfallers = {P0, P1} ⇒
    /// `Some(pid(0))` flips to `None`.
    #[test]
    fn live_winner_names_poison_faller() {
        let end = GameState::new_two_player(7);
        let start = end.clone();
        let mut delta = ResourceVector::default();
        delta.poison.insert(pid(1), 1);
        assert_eq!(
            live_mandatory_loop_winner(&start, &end, &delta),
            Some(pid(0)),
            "a pure-poison faller (opponent P1) makes P0 the sole non-faller winner"
        );
    }

    /// U7 (CR 704.5a + CR 704.5c): opponent P1 both loses life AND accrues poison — the
    /// SAME player is doomed by either clock, so P1 is a SINGLE faller and P0 is the sole
    /// non-faller winner.
    /// Revert-probe: drop the `|| delta.poison > 0` faller term (G-7) ⇒ P1 is no longer a
    /// faller ⇒ nonfallers = {P0, P1} ⇒ None.
    #[test]
    fn live_winner_same_player_life_and_poison_is_determinate() {
        let end = GameState::new_two_player(7);
        let start = end.clone();
        let mut delta = ResourceVector::default();
        delta.life.insert(pid(1), -1);
        delta.poison.insert(pid(1), 1);
        assert_eq!(
            live_mandatory_loop_winner(&start, &end, &delta),
            Some(pid(0)),
            "same-player life-loss AND poison is ONE faller (either clock dooms P1) — P0 wins"
        );
    }

    /// U7b SOUNDNESS (CR 104.2a): when EVERY living player accrues poison, there is no
    /// sole non-faller ⇒ no determinate winner ⇒ None. (Poisoning only ONE player in 2p
    /// hands the win to the other — the interesting refusal needs all seats poisoned.)
    /// Revert-probe: dropping the G-7 poison faller term ⇒ nonfallers = both ⇒ still None,
    /// so this pairs with the positive `same_player` test above to bracket the G-7 term.
    #[test]
    fn live_winner_all_players_poisoned_is_none() {
        let end = GameState::new_two_player(7);
        let start = end.clone();
        let mut delta = ResourceVector::default();
        delta.poison.insert(pid(0), 1);
        delta.poison.insert(pid(1), 1);
        assert_eq!(
            live_mandatory_loop_winner(&start, &end, &delta),
            None,
            "every living player poisoned ⇒ zero non-fallers ⇒ no determinate winner"
        );
    }

    /// U7c SOUNDNESS (CR 704.3, G-11): a ≥3p pod with two poison-fallers that cross 10 at
    /// DIFFERENT future cycles (equal per-cycle delta but UNEQUAL absolute poison at
    /// cycle_end) must NOT be named a determinate win — the first crossing eliminates one
    /// opponent while the other is still alive (a premature GameOver). Fail-safe None.
    /// Revert-probe: delete the G-11 absolute-poison equality check ⇒ this yields
    /// `Some(pid(0))` (a fail-open premature win).
    #[test]
    fn live_winner_staggered_absolute_poison_is_none() {
        let mut end = n_player(3);
        // Equal per-cycle poison delta (+1 each) but staggered absolute totals: P1 at 3,
        // P2 at 5 ⇒ they cross the 10-poison SBA in different batches.
        end.players[1].poison_counters = 3;
        end.players[2].poison_counters = 5;
        let start = end.clone();
        let mut delta = ResourceVector::default();
        delta.poison.insert(pid(1), 1);
        delta.poison.insert(pid(2), 1);
        assert_eq!(
            live_mandatory_loop_winner(&start, &end, &delta),
            None,
            "staggered absolute poison among ≥2 fallers ⇒ non-simultaneous 10-crossing ⇒ None"
        );
    }

    /// A pure opponent mill (no life or poison faller) is not shortcut here ⇒ None.
    #[test]
    fn live_winner_pure_mill_is_none() {
        let end = GameState::new_two_player(7);
        let start = end.clone();
        let mut delta = ResourceVector::default();
        delta.library_delta.insert(pid(1), -1);
        assert_eq!(
            live_mandatory_loop_winner(&start, &end, &delta),
            None,
            "PR-3 shortcuts only the life axis; a pure mill has no life faller"
        );
    }

    /// U9 SOUNDNESS (CR 101.2 + CR 104.3b): the faller CAN'T LOSE ⇒ None. Reverting
    /// the `player_has_cant_lose` firewall would end a game P1 cannot lose.
    #[test]
    fn live_winner_faller_cant_lose_is_none() {
        let mut end = GameState::new_two_player(7);
        add_cant_static(
            &mut end,
            1, // permanent controlled by the faller P1, affecting itself
            901,
            crate::types::statics::StaticMode::CantLoseTheGame,
        );
        let start = end.clone();
        let mut delta = ResourceVector::default();
        delta.life.insert(pid(1), -1);
        delta.life.insert(pid(0), 1);
        assert!(
            crate::game::sba::player_has_cant_lose(&end, pid(1)),
            "fixture sanity: P1 must actually have can't-lose"
        );
        assert_eq!(
            live_mandatory_loop_winner(&start, &end, &delta),
            None,
            "a forced loss can't be applied to a player who can't lose"
        );
    }

    /// CR 704.5a + CR 704.5c: each loss exemption stops only its own loss. "Don't lose
    /// the game for having 0 or less life" refuses a life faller but not a poison-only
    /// one, and the empty-library exemption refuses neither.
    #[test]
    fn live_winner_loss_exemption_covers_only_its_own_loss() {
        use crate::types::statics::{RuleModExemptionAction, StaticMode};
        let winner_with = |action: Option<RuleModExemptionAction>, life: i64, poison: i64| {
            let mut end = GameState::new_two_player(7);
            if let Some(action) = action {
                add_cant_static(&mut end, 1, 903, StaticMode::RuleModExemption { action });
            }
            assert!(!crate::game::sba::player_has_cant_lose(&end, pid(1)));
            let start = end.clone();
            let mut delta = ResourceVector::default();
            delta.life.insert(pid(1), life);
            delta.poison.insert(pid(1), poison);
            delta.life.insert(pid(0), 1);
            live_mandatory_loop_winner(&start, &end, &delta)
        };
        let zero_life = Some(RuleModExemptionAction::ZeroLife);
        let empty_draw = Some(RuleModExemptionAction::EmptyLibraryDraw);
        assert_eq!(winner_with(zero_life, -1, 0), None);
        assert_eq!(winner_with(zero_life, 0, 1), Some(pid(0)));
        assert_eq!(winner_with(None, -1, 0), Some(pid(0)));
        assert_eq!(winner_with(None, 0, 1), Some(pid(0)));
        assert_eq!(winner_with(empty_draw, -1, 0), Some(pid(0)));
    }

    /// U10 SOUNDNESS (CR 101.2 + CR 104.2b): the winner CAN'T WIN ⇒ None. Reverting
    /// the `player_has_cant_win` firewall would name a winner who cannot win.
    #[test]
    fn live_winner_winner_cant_win_is_none() {
        let mut end = GameState::new_two_player(7);
        add_cant_static(
            &mut end,
            0, // permanent controlled by the winner P0, affecting itself
            902,
            crate::types::statics::StaticMode::CantWinTheGame,
        );
        let start = end.clone();
        let mut delta = ResourceVector::default();
        delta.life.insert(pid(1), -1);
        delta.life.insert(pid(0), 1);
        assert!(
            crate::game::static_abilities::player_has_cant_win(&end, pid(0)),
            "fixture sanity: P0 must actually have can't-win"
        );
        assert_eq!(
            live_mandatory_loop_winner(&start, &end, &delta),
            None,
            "a player who can't win must not be named the loop winner"
        );
    }

    /// A net-zero cycle (every axis zero) has no life faller ⇒ None.
    #[test]
    fn live_winner_net_zero_is_none() {
        let end = GameState::new_two_player(7);
        let start = end.clone();
        let delta = ResourceVector::default();
        assert_eq!(
            live_mandatory_loop_winner(&start, &end, &delta),
            None,
            "a net-zero repeat is a draw, not a win — no life faller"
        );
    }

    // ===================================================================
    // N2 — MP winner predicate over a growing-cascade covering pair.
    // ===================================================================

    /// A mandatory, no-ordering-input `TriggeredAbility` stack entry (fixed GainLife,
    /// no target/condition) — the churn-kind whose growth `cover_modulo_growth`
    /// certifies. Same source/controller ⇒ one normalized kind.
    fn mtrig(entry_id: u64) -> crate::types::game_state::StackEntry {
        use crate::types::ability::{Effect, QuantityExpr, ResolvedAbility, TargetFilter};
        use crate::types::game_state::{StackEntry, StackEntryKind};
        let src = ObjectId(500);
        StackEntry {
            id: ObjectId(entry_id),
            source_id: src,
            controller: pid(0),
            kind: StackEntryKind::TriggeredAbility {
                source_id: src,
                ability: Box::new(ResolvedAbility::new(
                    Effect::GainLife {
                        amount: QuantityExpr::Fixed { value: 1 },
                        player: TargetFilter::Controller,
                    },
                    vec![],
                    src,
                    pid(0),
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
        }
    }

    fn n_player(n: u8) -> GameState {
        let mut s = GameState::new_two_player(7);
        while (s.players.len() as u8) < n {
            let mut p = s.players[1].clone();
            p.id = pid(s.players.len() as u8);
            s.players.push(p);
        }
        s
    }

    /// N2 POSITIVE: a 3-player all-opponent drain over a GROWING (covering) stack
    /// names the controller. The growing depth means the exact-depth equality never
    /// matches — only `cover_modulo_growth` can confirm, so the cover path IS
    /// exercised. REVERT-FAIL: restoring `living.len() != 2` ⇒ None (blocker B-WINNER).
    #[test]
    fn n2_three_player_all_opponent_drain_growing_stack() {
        let mut start = n_player(3);
        start.stack.push_back(mtrig(10));
        start.stack.push_back(mtrig(11));
        let mut end = start.clone();
        end.stack.push_back(mtrig(12)); // [G,G] -> [G,G,G]: covering growth
        assert!(
            !loop_states_equal_modulo_resources(&start, &end),
            "fixture: growing depth ⇒ exact-depth equality must NOT match (cover path required)"
        );
        assert!(
            loop_states_cover_modulo_growth(&start, &end),
            "fixture: the covering pair holds"
        );
        let mut delta = ResourceVector::default();
        delta.life.insert(pid(1), -1);
        delta.life.insert(pid(2), -1);
        delta.life.insert(pid(0), 2);
        assert_eq!(
            live_mandatory_loop_winner(&start, &end, &delta),
            Some(pid(0)),
            "3p all-opponent drain over a covering pair names the controller"
        );

        // Non-vacuity of the GROWTH arm: with a NON-covering grown stack (the extra
        // entry is a Spell, not a mandatory trigger) the board gate fails ⇒ None.
        let mut end_bad = start.clone();
        end_bad.stack.push_back(spell_entry(99));
        assert_eq!(
            live_mandatory_loop_winner(&start, &end_bad, &delta),
            None,
            "a grown stack that is NOT a covering pair (spell) must not name a winner"
        );

        // Control: the SAME delta at CONSTANT depth confirms via equality — proving
        // the positive above depends on the cover path, not the equality path.
        let flat = start.clone();
        assert_eq!(
            live_mandatory_loop_winner(&start, &flat, &delta),
            Some(pid(0)),
            "constant-depth confirms via the equality path"
        );
    }

    fn spell_entry(entry_id: u64) -> crate::types::game_state::StackEntry {
        use crate::types::game_state::{CastingVariant, StackEntry, StackEntryKind};
        StackEntry {
            id: ObjectId(entry_id),
            source_id: ObjectId(500),
            controller: pid(0),
            kind: StackEntryKind::Spell {
                card_id: CardId(1),
                ability: None,
                casting_variant: CastingVariant::Normal,
                actual_mana_spent: 0,
            },
        }
    }

    /// N2 HOSTILE: a 4-player table with a STATIC bystander (P3, no life delta) ⇒
    /// non-fallers {P0, P3} (len 2) ⇒ None.
    #[test]
    fn n2_four_player_static_bystander_is_none() {
        let end = n_player(4);
        let start = end.clone();
        let mut delta = ResourceVector::default();
        delta.life.insert(pid(1), -1);
        delta.life.insert(pid(2), -1);
        delta.life.insert(pid(0), 2);
        // P3 carries no delta ⇒ static ⇒ a second non-faller.
        assert_eq!(live_mandatory_loop_winner(&start, &end, &delta), None);
    }

    /// N2 HOSTILE: 3p where the controller ALSO loses ⇒ non-fallers {} ⇒ None (the
    /// CR 104.4a draw road; the strict draw path owns it).
    #[test]
    fn n2_controller_also_falls_is_none() {
        let end = n_player(3);
        let start = end.clone();
        let mut delta = ResourceVector::default();
        delta.life.insert(pid(0), -1);
        delta.life.insert(pid(1), -1);
        delta.life.insert(pid(2), -1);
        assert_eq!(live_mandatory_loop_winner(&start, &end, &delta), None);
    }

    /// N2 HOSTILE (CR 101.2): 3p all-opponent drain but a faller CAN'T LOSE ⇒ None.
    #[test]
    fn n2_faller_cant_lose_is_none() {
        let mut end = n_player(3);
        add_cant_static(
            &mut end,
            1,
            911,
            crate::types::statics::StaticMode::CantLoseTheGame,
        );
        let start = end.clone();
        let mut delta = ResourceVector::default();
        delta.life.insert(pid(1), -1);
        delta.life.insert(pid(2), -1);
        delta.life.insert(pid(0), 2);
        assert_eq!(live_mandatory_loop_winner(&start, &end, &delta), None);
    }

    /// N2 HOSTILE (R5-B2, predicate half): 3p all-opponent drain with UNEQUAL faller
    /// deltas over a valid covering pair ⇒ None (the fallers cross lethal in DIFFERENT
    /// resolutions, so the first CR 800.4a elimination is not terminal). REVERT-FAIL:
    /// dropping the `fallers.len() >= 2 ⇒ equal per-cycle delta` conjunct ⇒ Some(P0).
    #[test]
    fn n2_unequal_faller_deltas_is_none() {
        let mut start = n_player(3);
        start.stack.push_back(mtrig(10));
        start.stack.push_back(mtrig(11));
        let mut end = start.clone();
        end.stack.push_back(mtrig(12));
        assert!(
            loop_states_cover_modulo_growth(&start, &end),
            "fixture: the covering pair holds (isolates the simultaneity conjunct)"
        );
        let mut delta = ResourceVector::default();
        delta.life.insert(pid(1), -1);
        delta.life.insert(pid(2), -2); // unequal ⇒ staggered crossing
        delta.life.insert(pid(0), 3);
        assert_eq!(live_mandatory_loop_winner(&start, &end, &delta), None);
    }

    /// PR-7 54th (>2p forced-WIN negative control): a Walking Ballista in a 3-player
    /// pod pinging only ONE opponent (P1 drains, P2 static) must NOT declare a winner —
    /// CR 104.2a wins only when ALL opponents have left. fallers = {P1}, nonfallers =
    /// {P0, P2} (len 2), so the `nonfallers.len() != 1` gate returns None. This is the
    /// multiplayer analog of the self-ping control: it guards the "wrongly declares a
    /// win" mode when the unbounded pings are not distributed across the whole table.
    ///
    /// REVERT-FAIL: dropping the `nonfallers.len() != 1` all-opponents-fall gate
    /// (loop_check.rs ~:330) makes winner = nonfallers[0] = P0 pass every downstream
    /// check (the opponent drain IS P0's net-progress axis), flipping this None → a
    /// premature Some(P0). The paired positive below (both opponents fall) proves the
    /// machinery CAN name P0, so this None is attributable to the un-distributed ping,
    /// not a dead pipeline.
    #[test]
    fn ballista_mp_single_opponent_ping_no_false_win() {
        let end = n_player(3);
        let start = end.clone();
        let mut delta = ResourceVector::default();
        delta.life.insert(pid(1), -1); // ONLY P1 is pinged
                                       // P2 carries no delta ⇒ static (a second non-faller).
        assert_eq!(
            live_mandatory_loop_winner(&start, &end, &delta),
            None,
            "pinging one of two opponents in 3p is not a win (CR 104.2a): the other lives"
        );
    }

    /// PR-7 54th (>2p forced-WIN paired positive): the SAME 3-player pod when the pings
    /// ARE distributed — both opponents fall by an EQUAL, simultaneous −1 each cycle
    /// (P0 offsets +2) — names P0 the winner. fallers = {P1, P2}, nonfallers = {P0}
    /// (len 1), equal per-cycle deltas ⇒ they cross lethal in the same CR 704.3 SBA
    /// batch ⇒ Some(P0). Board-equal via `start == end.clone()` (constant depth). This
    /// pairs with the single-faller None above to make it non-vacuous.
    ///
    /// REVERT-FAIL: dropping the `fallers.len() >= 2 ⇒ equal per-cycle delta`
    /// simultaneity conjunct is probed by `n2_unequal_faller_deltas_is_none`; this test
    /// pins the equal-delta Some(P0) that gate admits.
    #[test]
    fn ballista_mp_all_opponents_distributed_ping_wins() {
        let end = n_player(3);
        let start = end.clone();
        let mut delta = ResourceVector::default();
        delta.life.insert(pid(1), -1);
        delta.life.insert(pid(2), -1); // equal ⇒ simultaneous crossing
        delta.life.insert(pid(0), 2); // controller lifegain offset
        assert_eq!(
            live_mandatory_loop_winner(&start, &end, &delta),
            Some(pid(0)),
            "a distributed ping that drops every opponent equally names the controller (CR 104.2a)"
        );
    }

    // ===================================================================
    // N5 — m9 monotonicity + R5-B2 per-frame simultaneity (pure fn tests).
    // ===================================================================

    /// Build a state whose players 0..lives.len() carry the given life totals.
    fn frame(lives: &[i32]) -> GameState {
        let mut s = n_player(lives.len() as u8);
        for (i, &l) in lives.iter().enumerate() {
            s.players[i].life = l;
        }
        s
    }

    /// N5: `winner_life_never_dips` — monotone non-decreasing ⇒ true; a
    /// dip-and-recover whose NET delta is ≥ 0 (a net-delta check cannot see it) ⇒
    /// false. REVERT-FAIL: gutting the fn (or dropping its seam call) admits the dip.
    #[test]
    fn n5_winner_life_never_dips() {
        let mono = [frame(&[5]), frame(&[5]), frame(&[7])];
        let mono_refs: Vec<&GameState> = mono.iter().collect();
        assert!(winner_life_never_dips(&mono_refs, pid(0)));

        let dip = [frame(&[5]), frame(&[2]), frame(&[5])];
        let dip_refs: Vec<&GameState> = dip.iter().collect();
        assert!(
            !winner_life_never_dips(&dip_refs, pid(0)),
            "a 5→2→5 intra-window dip (net ≥ 0) must be rejected"
        );
    }

    /// N5: `fallers_lives_pairwise_equal` — two fallers equal at every frame ⇒ true;
    /// diverging lives ⇒ false (the staggered-crossing CR 800.4a machinery-removal
    /// shape). REVERT-FAIL: gutting the fn (or dropping its seam call) admits it.
    #[test]
    fn n5_fallers_lives_pairwise_equal() {
        let equal = [frame(&[20, 10, 10]), frame(&[20, 9, 9]), frame(&[20, 8, 8])];
        let equal_refs: Vec<&GameState> = equal.iter().collect();
        assert!(fallers_lives_pairwise_equal(&equal_refs, &[pid(1), pid(2)]));

        let diverge = [
            frame(&[20, 10, 20]),
            frame(&[20, 9, 19]),
            frame(&[20, 8, 18]),
        ];
        let diverge_refs: Vec<&GameState> = diverge.iter().collect();
        assert!(
            !fallers_lives_pairwise_equal(&diverge_refs, &[pid(1), pid(2)]),
            "P1@10 / P2@20 staggered lives must be rejected"
        );
    }

    /// T-B1i (PR-7 Phase 4d-i discriminator): `detect_loop` MUST reject a
    /// convoke-fodder pair — the offline classifier stays on the object-growth cover
    /// and does NOT adopt the fodder predicate. Non-vacuity pair:
    ///   (1) `detect_loop(...) == None`, AND
    ///   (2) `loop_states_cover_modulo_fodder_growth(...) == true`
    /// so the `None` in (1) is because `detect_loop` does not USE the fodder cover —
    /// not because the frames are un-coverable. Revert-failing: wiring the fodder
    /// predicate into `detect_loop`'s gate-1 (`… || loop_states_cover_modulo_fodder_
    /// growth(...)`) flips (1) to `Some` — gate 2 `net_progress_for` passes on
    /// `tokens_created = 1` and gate 3 `unbounded` is non-empty, so gate 1 is the sole
    /// determinant.
    #[test]
    fn t_b1i_detect_loop_rejects_convoke_fodder_pair() {
        use crate::types::keywords::Keyword;

        fn inert_saproling(state: &mut GameState, id: u64, tapped: bool) -> ObjectId {
            let oid = ObjectId(id);
            let mut o = GameObject::new(
                oid,
                CardId(id),
                PlayerId(0),
                "Saproling".into(),
                Zone::Battlefield,
            );
            o.tapped = tapped;
            state.objects.insert(oid, o);
            state.battlefield.push_back(oid);
            oid
        }

        let mut prior = GameState::new_two_player(7);
        // Inert recast engine (distinct name ⇒ not fodder), constant across frames.
        {
            let eid = ObjectId(800);
            let engine = GameObject::new(
                eid,
                CardId(800),
                PlayerId(0),
                "Engine".into(),
                Zone::Battlefield,
            );
            prior.objects.insert(eid, engine);
            prior.battlefield.push_back(eid);
        }
        inert_saproling(&mut prior, 700, false);
        inert_saproling(&mut prior, 701, false);
        inert_saproling(&mut prior, 702, false);
        inert_saproling(&mut prior, 703, false);
        inert_saproling(&mut prior, 704, true);
        // Convoke recast card in hand — trips the object-growth cost firewall; present
        // in BOTH frames.
        {
            let cid = ObjectId(900);
            let mut card = GameObject::new(
                cid,
                CardId(900),
                PlayerId(0),
                "Sprout Swarm".into(),
                Zone::Hand,
            );
            card.keywords = vec![Keyword::Convoke];
            prior.objects.insert(cid, card);
        }

        let mut current = prior.clone();
        current.objects.get_mut(&ObjectId(700)).unwrap().tapped = true; // tap one untapped
        inert_saproling(&mut current, 705, false); // reproduce one untapped
                                                   // untapped 4→4, tapped 1→2, total 5→6.

        // gates 2+3 pass on tokens_created ⇒ gate 1 is the sole determinant.
        let delta = ResourceVector {
            tokens_created: std::collections::BTreeMap::from([(pid(0), 1)]),
            ..Default::default()
        };

        // (1) The offline classifier rejects the convoke-fodder pair.
        assert!(
            detect_loop(&prior, &current, &delta, pid(0), false).is_none(),
            "detect_loop must REJECT a convoke-fodder pair (it stays on the object-growth cover)"
        );
        // (2) The frames ARE a valid fodder cover — proves (1) is not vacuous.
        let saproling_class = GameObject::new(
            ObjectId(999),
            CardId(999),
            PlayerId(0),
            "Saproling".into(),
            Zone::Battlefield,
        );
        assert!(
            crate::analysis::resource::loop_states_cover_modulo_fodder_growth(
                &prior,
                &current,
                &saproling_class,
                pid(0),
            ),
            "the frames must be a valid fodder cover (so the None in (1) is non-vacuous)"
        );
    }
}
