//! CR 732.2a: a shortcut is "a sequence of game choices, for all players, that may
//! be legally taken based on the current game state and the predictable results."
//! A [`DecisionTemplate`] captures that sequence so it can be replayed verbatim when a
//! simultaneous-trigger group recurs (CR 603.3b ordering) or driven across loop
//! iterations as a predictable shortcut (CR 732.2a).

use crate::types::game_state::{GameState, WaitingFor, YieldTarget};
use crate::types::identifiers::ObjectId;
use crate::types::mana::{ManaColor, ManaType};
use crate::types::player::PlayerId;
use crate::types::zones::Zone;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
// NOTE: `matches_target_filter`/`FilterContext`/`TargetFilter` are NOT imported — their
// only consumer, `TargetSchedule::IndexedClass`, is deferred to Phase 4/B3 (RULED
// Deferral 2). `ResourceAxis` is likewise not imported — its only consumer,
// `IterationCount::UntilResource`, is deferred out of Phase 1 (reviewer G7).

/// REUSED verbatim from the priority-yield subsystem. CR 117.3d is the priority-pass
/// *provenance* of the [`YieldTarget`] type ("…the next player in turn order receives
/// priority") — it is NOT an object-identity rule; CR 400.7 is the object-*identity*
/// rule the matcher actually enforces. `ThisObject{source_id,incarnation}` binds one
/// incarnation (a re-entered permanent bumps `incarnation` and stops matching —
/// CR 400.7); `AllCopies{card_id}` binds card identity (survives token death
/// CR 704.5d, matches new copies). For loops minting fresh tokens each cycle prefer the
/// `AllCopies` arm — ObjectId+incarnation churn every iteration, card identity does not.
pub type DecisionSource = YieldTarget;

/// 0-based iteration index within a `Scheduled` replay. CR 732.2a: the schedule is a
/// pure function of THIS value (never of a prior iteration's outcome).
pub type IterationIndex = u32;

/// CR 603.3b (TriggerOrdering) / CR 732.2a (LoopChoice): which decision family a
/// template captures. The `key` discriminant that lets one `decision_templates` Vec
/// hold both the trigger-order templates B2 consults and the loop-choice templates
/// B3/B5 will add, so the gate can filter to `TriggerOrdering` only. The FILTER it
/// enables is load-bearing now (the gate must ignore non-ordering templates), and
/// `LoopChoice`'s own consumer is now known: it is the CROSS-EPISODE CARRIER. A
/// `LoopChoice` entry in `GameState::decision_templates` survives the CR 603.3b batch
/// boundary — `GameState::clear_ephemeral_trigger_order_templates`' retain predicate is
/// scoped to `TriggerOrdering` — so it is the vehicle a later episode's declaration can
/// ride, and nothing populates one today.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum DecisionKind {
    TriggerOrdering,
    LoopChoice,
}

/// Order-insensitive identity of a recurring decision group. `sources` is stored
/// **sorted + coalesced** (canonical `(identity, multiplicity)` multiset) so equality
/// and dedup are order-independent — requires `Ord` on [`DecisionSource`]. A group
/// "recurs" (and a shrinking deferred tail still matches) when its source multiset is a
/// **sub-multiset** of a template's `sources` — see [`DecisionGroupKey::covers`].
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct DecisionGroupKey {
    /// Canonical `(identity, multiplicity)` pairs, sorted ascending by identity.
    pub sources: Vec<(DecisionSource, usize)>,
    pub kind: DecisionKind,
}

impl DecisionGroupKey {
    /// Coalesce a raw per-trigger source list into canonical sorted
    /// `(identity, multiplicity)` form. One source firing N triggers becomes one
    /// `(source, N)` pair, so both ordering and duplicate-fire are order-independent.
    pub fn from_sources(sources: &[DecisionSource], kind: DecisionKind) -> Self {
        Self {
            sources: coalesce_sources(sources),
            kind,
        }
    }

    /// Sub-multiset test: every `(source, mult)` in `group` has multiplicity ≤ this
    /// key's multiplicity for the same source. A shrinking deferred suffix (⊆ the full
    /// batch) therefore stays covered. Exact-identity match — registration and matching
    /// build each [`DecisionSource`] from the same `(source_id, incarnation)` / `card_id`,
    /// so no incarnation wildcard is needed (a batch never changes a source's
    /// incarnation mid-flight).
    pub fn covers(&self, group: &[DecisionSource]) -> bool {
        coalesce_sources(group).iter().all(|(src, need)| {
            self.sources
                .iter()
                .find(|(s, _)| s == src)
                .is_some_and(|(_, have)| have >= need)
        })
    }

    /// EPHEMERAL (the per-batch CR 603.3b coverage marker) iff every source is a
    /// `ThisObject` incarnation. Mid-batch only; cleared before the next Priority frame.
    pub fn is_ephemeral(&self) -> bool {
        !self.sources.is_empty()
            && self
                .sources
                .iter()
                .all(|(s, _)| matches!(s, YieldTarget::ThisObject { .. }))
    }

    /// PERSISTENT (a saved player-ordering preference, CR 704.5d) iff every source is
    /// an `AllCopies` card identity. Survives across batches and loop iterations.
    pub fn is_persistent(&self) -> bool {
        !self.sources.is_empty()
            && self
                .sources
                .iter()
                .all(|(s, _)| matches!(s, YieldTarget::AllCopies { .. }))
    }
}

/// Sort + coalesce duplicate identities into `(identity, multiplicity)` pairs.
fn coalesce_sources(sources: &[DecisionSource]) -> Vec<(DecisionSource, usize)> {
    let mut sorted: Vec<DecisionSource> = sources.to_vec();
    sorted.sort();
    let mut out: Vec<(DecisionSource, usize)> = Vec::new();
    for s in sorted {
        match out.last_mut() {
            Some((prev, count)) if *prev == s => *count += 1,
            _ => out.push((s, 1)),
        }
    }
    out
}

/// CR 732.2a: the captured player decisions for one recurring decision group.
/// `key` is the order-insensitive identity B2 looks the template up by (its
/// `kind` selects trigger-ordering vs loop-choice; its `sources` multiset is the
/// coverage marker the gate matches a recurring group against).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct DecisionTemplate {
    pub owner: PlayerId,
    /// Pins in the group's canonical decision order.
    pub decisions: Vec<PinnedDecision>,
    pub replay: ReplayMode,
    pub key: DecisionGroupKey,
}

impl DecisionTemplate {
    /// CR 732.2a: this template as a declaration of `count` states it — a `Piecewise` segment
    /// starting at or past `count` names no repetition the count reaches, so it is dropped.
    pub(crate) fn cut_schedules_at(&mut self, count: &IterationCount) {
        let IterationCount::Fixed(count) = *count else {
            return;
        };
        for decision in &mut self.decisions {
            if let PinnedDecision::Targets { targets, .. } = decision {
                for pin in targets {
                    if let TargetPin::Scheduled(TargetSchedule::Piecewise(steps)) = pin {
                        steps.retain(|(start, _)| *start < count);
                    }
                }
            }
        }
    }

    /// CR 732.2a: the iteration indices at which [`resolve`] may answer differently than at the
    /// index before, on one unchanged board, or `None` where no finite list holds them. A pin
    /// reads the index only through a [`TargetSchedule`]: a constant never changes, a piecewise
    /// schedule changes at its declared starts (before its first start it has no entry, which is
    /// a change too), and a round robin of two or more changes at every index.
    ///
    /// WILDCARD-FREE over [`PinnedDecision`], [`TargetPin`] and [`TargetSchedule`], so a decision
    /// kind, a pin kind or a schedule that reads the index some other way fails to build here.
    pub(crate) fn resolution_change_points(&self) -> Option<BTreeSet<IterationIndex>> {
        let mut points = BTreeSet::new();
        for decision in &self.decisions {
            match decision {
                PinnedDecision::Targets { targets, .. } => {
                    for target in targets {
                        match target {
                            // `resolve_target` hands neither of these the iteration index.
                            TargetPin::ByIdentity(_) | TargetPin::Player(_) => {}
                            TargetPin::Scheduled(schedule) => match schedule {
                                TargetSchedule::Constant(_) => {}
                                TargetSchedule::RoundRobin(schedule) => {
                                    if schedule.len() > 1 {
                                        return None;
                                    }
                                }
                                TargetSchedule::Piecewise(schedule) => {
                                    points.extend(schedule.iter().map(|(start, _)| *start));
                                }
                            },
                        }
                    }
                }
                PinnedDecision::Order { .. }
                | PinnedDecision::Mode { .. }
                | PinnedDecision::MayChoice { .. }
                | PinnedDecision::UnlessBreak { .. }
                | PinnedDecision::ManaColor { .. }
                | PinnedDecision::ConvokeTaps { .. }
                | PinnedDecision::CleanupDiscard { .. } => {}
            }
        }
        Some(points)
    }
}

/// CR 732.2a: WHICH CHOICE a [`DecisionSlot`] names, typed rather than numbered. One
/// variant per choice point a CR 732.2a proposal can name; `ReplacementOrder` is minted only for
/// a replacement order the record never made. The set is closed by the
/// exhaustive, wildcard-free matches in `GameState::record_point_answer` and
/// `period_confirm::decision_prompt`, so a new variant build-breaks there, where the
/// decision about it is then taken explicitly.
///
/// The four variants sharing the [`PinnedDecision::Targets`] pin are why the type exists:
/// one object can be a mana ability's cost source AND a resolving trigger's source, so a
/// pin variant plus a source is not an identity.
///
/// DECLARATION ORDER IS A DESIGN CONSTRAINT, not an accident: [`DecisionSlot`] derives
/// `Ord` and `GameAction::DeclareShortcut` participates in deterministic AI action
/// ordering, so `AnnouncedTarget` is declared BEFORE `MayGate` to reproduce the order a
/// source's announced-target slot and its "may" slot compared in while the ordinal
/// carried the kind half. That pair is the only one any published set compares; the
/// remaining variants' relative order is free but fixed by this declaration.
///
/// `Copy` — which [`DecisionSlot`] itself cannot derive, since [`DecisionSource`] is not
/// `Copy` — so points compare and pass by value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum ChoicePoint {
    /// CR 601.2c (reached for a triggered ability via CR 603.3d) + CR 115.2: a target
    /// announced as the spell or ability is put on the stack.
    AnnouncedTarget,
    /// CR 603.5: the optional "may" a triggered ability's effect offers as it resolves.
    MayGate,
    /// CR 603.3b: the position its controller puts one simultaneously-triggered ability at
    /// on the stack.
    TriggerOrder,
    /// CR 602.2b -> CR 601.2h: which permanents the player chose to tap to PAY an
    /// activation cost. Activating follows the casting process of CR 601.2b-i, and
    /// CR 601.2h is where the total cost is paid.
    TapCost,
    /// CR 701.34a: the permanents and/or players a proliferate chooses — a merely CHOSEN
    /// set, not a targeted one.
    ProliferateSet,
    /// CR 608.2d: the objects or the option an effect instructs a player to choose as the spell
    /// or ability resolves — a choice other than one already made as part of casting.
    ResolutionSet,
    /// CR 608.2d + CR 605.3b: the color an "add one mana of any color" mana ability
    /// produces. CR 605.3b is why that choice never reaches the stack.
    ManaColor,
    /// CR 702.51a: which untapped creatures are tapped to pay convoke.
    ConvokeTaps,
    /// CR 700.2: which modes of a modal spell or ability were chosen.
    Mode,
    /// CR 732.6: the pay-or-decline choice an "[A] unless [B]" effect offers inside a loop.
    UnlessBreak,
    /// CR 616.1: which applicable replacement or prevention effect the affected player applies next.
    ReplacementOrder,
    /// CR 508.1b: which player, planeswalker or battle an attacking creature attacks.
    AttackTarget,
    /// CR 514.1: which cards the active player discards to their maximum hand size.
    CleanupDiscard,
}

/// Identifies one free choice within a group, on three axes answering three different
/// questions: WHO asked (the CR 400.7-stable [`DecisionSource`]), WHICH CHOICE they asked
/// ([`ChoicePoint`]), and WHICH INSTANCE of that choice on that source this slot names
/// (`index` — e.g. the second of two announced-target points one ability publishes).
/// Neither of the last two means the other's thing. It derives a canonical order because
/// `GameAction::DeclareShortcut` participates in deterministic AI action ordering.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct DecisionSlot {
    pub source: DecisionSource,
    pub point: ChoicePoint,
    pub index: u8,
}

impl DecisionSlot {
    /// The FIRST slot of `point` on `source` — instance `0` of that class. Every producer
    /// naming one choice of a kind per source mints through here; a SECOND instance of one
    /// (source, point) class is the only reason to build the literal directly.
    ///
    /// `pub`, not `pub(crate)`: `crates/engine/tests/integration/` is a SEPARATE CRATE, and
    /// a `pub(crate)` constructor is unnameable there, so the integration rows would
    /// hand-roll the very literal this constructor exists to delete.
    /// Every field of this `pub` struct in this `pub` module is already `pub`, so this adds
    /// no reachability the type does not already have — it only removes the literal.
    pub fn first(source: DecisionSource, point: ChoicePoint) -> Self {
        Self {
            source,
            point,
            index: 0,
        }
    }
}

/// CR 603.5: whether a "may" pin takes the optional action or declines it. Typed (not `bool`)
/// so both outcomes are self-documenting at every construction and match site.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum MayChoiceOption {
    Take,
    Decline,
}

/// CR 732.6: whether an "[A] unless [B]" pin pays [B] to break the loop, or declines and takes [A].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum UnlessPaymentOption {
    Pay,
    Decline,
}

/// One pinned decision. Variants are distinct CR choice KINDS (ordering / targeting /
/// modal / optional-"may" / "[A] unless [B]" break), not a parameterization axis.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum PinnedDecision {
    /// CR 603.3b: place this slot's trigger at ordering position `pos`, or, at
    /// [`ChoicePoint::ReplacementOrder`], CR 616.1: apply this source's replacement effect at
    /// place `pos`. No PUBLISHED point carries `TriggerOrder`, which keeps a trigger order
    /// outside a declaration's slot space.
    Order { slot: DecisionSlot, pos: u8 },
    /// CR 608.2b: targets for a slot; each re-resolved to a live legal ObjectId per
    /// iteration.
    Targets {
        slot: DecisionSlot,
        targets: Vec<TargetPin>,
    },
    /// CR 700.2 modal: chosen mode indices (mirrors `GameAction::SelectModes.indices`).
    Mode {
        slot: DecisionSlot,
        indices: Vec<usize>,
    },
    /// CR 603.5 / a "may" effect: take the optional action or not.
    MayChoice {
        slot: DecisionSlot,
        take: MayChoiceOption,
    },
    /// CR 732.6: pay or decline an "[A] unless [B]" break.
    UnlessBreak {
        slot: DecisionSlot,
        pay: UnlessPaymentOption,
    },
    /// CR 601.2h + CR 702.51a/b: pay a convoke `ManaPayment` by tapping the minimal
    /// deterministic set of untapped creatures matching the live post-affinity color
    /// requirement. State-independent: the concrete creatures are re-bound LIVE each
    /// iteration (fodder-first order — reproduced tokens preferred, newest first; lowest
    /// ObjectId among nontokens) via `select_convoke_taps`, a pure function of (live legal untapped
    /// set, locked cost) per CR 732.2a — so no per-iteration creature is latched here.
    ConvokeTaps { slot: DecisionSlot },
    /// CR 608.2d + CR 605.3b: a fixed mana-color choice for an "add one mana of any color"
    /// mana ability whose product pays a colored downstream cost (the loop's mana-neutrality
    /// authority — e.g. Relic of Legends' Blue feeding Freed from the Real's `{U}` untap).
    /// LATCHED to the color the player produced in the demonstrated iteration and copied
    /// through unchanged every replay (the color is a constant, not a per-iteration re-binding —
    /// CR 732.2a "predictable results"). Distinct CR choice KIND (color selection, CR 608.2d),
    /// not a parameterization of the target/modal/may axes. `slot.point` disambiguates it from a
    /// tap-cost `Targets` pin on the SAME mana-ability source —
    /// [`ChoicePoint::ManaColor`] against [`ChoicePoint::TapCost`], a type fact rather than a
    /// numbering convention.
    ManaColor {
        slot: DecisionSlot,
        color: ManaColor,
    },
    /// CR 514.1 + CR 401.2: discard to maximum hand size with the cards one selection authority
    /// chooses live each repetition, so the pin names no card, which may be face down at the offer.
    CleanupDiscard { slot: DecisionSlot },
}

/// CR 732.2a: whether an offer's producer measured a repetition threshold.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum RepetitionBound {
    Measured,
    #[default]
    Unmeasured,
}

/// CR 732.2a: the READ-side decision schema an interactive loop-shortcut OFFER exposes so the
/// frontend can render the open choices + collect pins. 1:1 read-side dual of the write-side
/// `Vec<PinnedDecision>` (the FE picks from each point's legal set → a pin). Every field is
/// derived from board state the offer recipient may legally see; hidden-info legal targets are
/// redacted for other viewers in `game::visibility::filter_state_for_viewer`. Snapshotted at
/// offer construction.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShortcutDecisionSchema {
    /// CR 732.1b: the proposed repeat mode. `Fixed(n)` seeds the frontend count picker for an
    /// optional loop, and is the count [`ShortcutDecisionSchema::suggestion`] drives — the count roles are stated on
    /// [`ShortcutDecisionSchema::suggested_declaration`].
    pub iteration_count: IterationCount,
    /// CR 732.2a: whether this offer's producer MEASURED a repetition threshold — the CR 704
    /// threshold crossing, for a turn-cycle period the cleanup hand bound (CR 514.1), or the
    /// repetitions the counting replay performed (CR 118.3). `Unmeasured` means no axis of the
    /// period consumes any living seat, so the board licenses no threshold rather than one that
    /// happens to be large.
    ///
    /// Read by [`ShortcutDecisionSchema::is_bounded`] — the one question it answers — and by
    /// nothing that publishes or enforces a count, which
    /// [`ShortcutDecisionSchema::deliverable_capacity`] below is the field for.
    #[serde(default)]
    pub repetition_bound: RepetitionBound,
    /// The highest count an accept may legally SPECIFY against this offer: the threshold the
    /// producer measured, or `MAX_SHORTCUT_CYCLES` where none was measured, capped at
    /// `MAX_SHORTCUT_CYCLES` either way, and at the repetitions whose player-resource edits the
    /// engine can represent where the producer measured them (`analysis::headroom`). A
    /// legality ceiling, not a delivery promise — the
    /// consumption seam re-derives its own bound on the board the drive runs against
    /// (`game::engine::shortcut_consumption_bound`) and may stop the drive short of this.
    /// Derived once, in
    /// `game::engine::build_shortcut_schema`. Deliberately CARRIES NO CR NUMBER: the rules
    /// place no ceiling on how many times a shortcut may be repeated (CR 732.2a's own example
    /// runs to a million), so this budget is ours, not the game's — the same labelling ground
    /// the declare handler's budget arm states.
    ///
    /// The single authority for how HIGH a count may go, and only for that: the declared-count
    /// check in `game::engine` rejects a `Fixed(n)` above it, and `game::interaction` publishes
    /// it as the count picker's ceiling. Whether a given
    /// declaration may legally specify a count at or below it is [`declaration_conforms`]'
    /// question, not this field's. `IterationCount` above is the *suggestion*; this is the
    /// *ceiling*, and they are deliberately separate fields.
    #[serde(default = "default_deliverable_capacity")]
    pub deliverable_capacity: u32,
    /// Whether the producer measured the representable headroom `deliverable_capacity` folds in.
    /// The capacity alone cannot say: a capacity at the budget is both "measured, and the whole
    /// budget fits" and "a save written before the measurement existed". Durable because an
    /// offer carrying neither its per-period signature nor its confirmed period gives the declare
    /// seam nothing to measure again, so the producer's measurement is the only one it has.
    #[serde(default)]
    pub headroom: RepresentableHeadroom,
    /// The open per-iteration decision-points needing pins. EMPTY for a choice-free drain.
    pub points: Vec<DecisionPoint>,
    /// CR 702.51a: total untapped creatures the controller may tap for convoke across every
    /// `ConvokeTaps` point — engine-owned so the frontend renders the count directly instead of
    /// re-deriving it (display-layer purity). Sum of each `ConvokeTaps.tappable.len()`.
    #[serde(default)]
    pub convoke_tappable_count: usize,
    /// CR 732.2a: the declaration this offer SUGGESTS, where it drives further than the
    /// published one. The three count roles:
    ///
    /// * the published declaration (`WaitingFor::LoopShortcut.declaration`) is the OBSERVATION
    ///   the charge model reads; its `replay` stamp is its OWN count — how far it drives, clamped
    ///   to [`ShortcutDecisionSchema::deliverable_capacity`] — and it is validated at that count;
    /// * this declaration is the witness `game::engine::bounded_offer_tail` builds, stamped and
    ///   validated at [`ShortcutDecisionSchema::iteration_count`]: the most repetitions of it the
    ///   proposer survives (its whole cascade, or one short of the proposer's own crossing —
    ///   CR 704.5a / CR 704.5b / CR 704.5c), capped at the capacity. Published only when that count exceeds the own
    ///   count and the witness conforms there;
    /// * [`ShortcutDecisionSchema::iteration_count`] is this declaration's count when one is
    ///   published, else the published declaration's own count.
    #[serde(default)]
    pub suggested_declaration: Option<DecisionTemplate>,
    /// CR 603.3d + CR 601.2c: when the top stack entry at the offer is a charged target slot's
    /// trigger, the seat it latched — the aim its first repetition resolves. A
    /// snapshot for `game::interaction`, which reads no `GameState`; the engine's own seams
    /// re-read it off the board they ask about (`game::engine::leading_announcement_aims`).
    #[serde(default)]
    pub leading_aims: Vec<(DecisionSlot, PlayerId)>,
}

/// A schema deserialized from a pre-bound snapshot carries no capacity. The
/// forward-compatible default is the global safety limit, which is what every producer
/// emitted before either field existed. It is NOT a proof that the take can perform that many
/// repetitions: `game::engine::handle_declare_shortcut` re-derives the representable headroom on
/// the board it declares against — from the offer's per-period signature or by replaying its
/// confirmed period — before any response window opens, so a restored budget never reaches a
/// proposal unchecked. Recovering the BOUNDEDNESS of a pre-split save is not a default's job — a
/// per-field default cannot read the legacy key that carried both answers — and is done by
/// `types::game_state`'s migration chain before serde runs.
///
/// DELIBERATELY NOT MIRRORED in `client/src/adapter/types.ts::ShortcutDecisionSchema`, neither
/// this capacity nor the bound above it: the frontend never reads either, it reads
/// the already-clamped ceiling the engine publishes as
/// `InteractionShortcutCountSpec::Fixed { max }`. Mirroring them would hand the display layer
/// two numbers it would have to reconcile — exactly the derive-in-the-frontend the layer rule
/// forbids.
fn default_deliverable_capacity() -> u32 {
    crate::game::engine::MAX_SHORTCUT_CYCLES
}

/// Whether an offer's producer measured how many repetitions the engine can represent
/// (`analysis::headroom`) — an engine limit, not a rules one, so it carries no CR number.
///
/// An offer carrying its per-period signature or its confirmed period has that headroom
/// re-derived at declare (`game::engine::handle_declare_shortcut`), so this marker is read only
/// for an offer that carries neither, whose headroom can be stated only by the producer that
/// measured it; an unmeasured one declares no count.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum RepresentableHeadroom {
    /// No measurement: a save written before the field existed. Its capacity is the engine budget
    /// standing in for a number nobody proved the take can perform.
    #[default]
    Unmeasured,
    /// The producer measured the headroom and folded it into `deliverable_capacity`.
    Measured,
}

// CR 732.2a: `IterationCount` carries no `Default` and its `Fixed(u32)` is a tuple variant
// (so a derived `#[default]` cannot apply) — hand-impl the forward-compat deser default the
// `#[serde(default)]` on `WaitingFor::LoopShortcut.schema` needs.
impl Default for ShortcutDecisionSchema {
    fn default() -> Self {
        Self {
            iteration_count: IterationCount::Fixed(0),
            repetition_bound: RepetitionBound::default(),
            deliverable_capacity: default_deliverable_capacity(),
            headroom: RepresentableHeadroom::Unmeasured,
            points: Vec::new(),
            convoke_tappable_count: 0,
            suggested_declaration: None,
            leading_aims: Vec::new(),
        }
    }
}

impl ShortcutDecisionSchema {
    /// CR 732.2a: the declaration a declarer who overrides nothing takes — the suggested
    /// declaration, else `published`.
    pub fn suggestion<'a>(
        &'a self,
        published: Option<&'a DecisionTemplate>,
    ) -> Option<&'a DecisionTemplate> {
        self.suggested_declaration.as_ref().or(published)
    }

    /// CR 732.2a: `true` iff this offer's producer MEASURED a CR 704.5a / CR 704.5c /
    /// CR 104.3c repetition threshold inside the loop. A producer that measured none
    /// publishes the absence, so an unnarrowed offer is NOT bounded in this sense.
    ///
    /// The SINGLE AUTHORITY for that question, and the reason it is a method rather than an
    /// inline test repeated at each caller: it is the only reader of `repetition_bound` as a
    /// VERDICT — the per-viewer projection in `game::visibility` copies the field
    /// through unredacted and asks nothing of it — and it crosses the crate boundary:
    /// `phase-ai`'s declare policy asks this question and never inspects the field. The question
    /// is about what was measured, never about the capacity, which every offer carries.
    pub fn is_bounded(&self) -> bool {
        self.repetition_bound == RepetitionBound::Measured
    }
}

/// One open decision-point. `slot` is the same [`DecisionSlot`] the frontend echoes on the
/// [`PinnedDecision`] it produces; `kind` carries that decision's legal option set.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DecisionPoint {
    pub slot: DecisionSlot,
    pub kind: DecisionPointKind,
}

/// Legal option set for one decision-point. EXHAUSTIVE, wildcard-free 1:1 read-side peer of
/// the loop-declaration [`PinnedDecision`] variants (`Order`'s peer is a CR 616.1 replacement
/// order; a CR 603.3b trigger order has none). Externally tagged → FE-consumable
/// JSON (`{"ConvokeTaps":{"tappable":[..]}}`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum DecisionPointKind {
    /// CR 608.2b: the legal targets for the slot (native `find_legal_targets` output).
    Targets {
        legal_targets: Vec<crate::types::ability::TargetRef>,
        min_targets: u32,
        max_targets: u32,
        ordered: bool,
    },
    /// CR 702.51a: untapped creatures the controller may tap for convoke (informational — the
    /// concrete taps are re-bound live by `select_convoke_taps`).
    ConvokeTaps { tappable: Vec<ObjectId> },
    /// CR 700.2 modal: the selectable mode indices.
    Mode {
        available_modes: Vec<usize>,
        min_modes: u32,
        max_modes: u32,
        allow_repeats: bool,
    },
    /// CR 603.5: a binary "may" — the slot alone identifies it (FE renders yes/no).
    MayChoice,
    /// CR 732.6: a binary "[A] unless [B]" break — pay or decline.
    UnlessBreak,
    /// CR 608.2d: a fixed mana-color choice — informational read-side (the color is latched;
    /// the FE renders it read-only, there is no per-iteration re-selection). Externally
    /// tagged → `{"ManaColor":{"color":"Blue"}}`.
    ManaColor { color: ManaColor },
    /// CR 616.1: the place `pos` among `positions` replacement effects at which the affected
    /// player applies this slot's effect.
    Order { pos: u8, positions: u8 },
    /// CR 514.1: the cleanup discard, stated read-only; its cards are chosen live.
    CleanupDiscard,
}

/// CR 115.2 + CR 601.2c: WHO one announcement names, stored in re-bindable form. The
/// storable dual of [`ConcreteTarget`], which already draws exactly this two-way split at
/// the RESOLVED end of the same pipeline — so this adds no categorical boundary, it gives
/// the existing one a pre-resolution spelling.
///
/// PROVENANCE, and it is the whole point of the type: a `Seat` here is judged by the point
/// its slot answers. At a target point it is a TARGET (CR 601.2c), judged by
/// `game::targeting::player_is_legal_target` — existence PLUS CR 702.11c hexproof /
/// CR 702.18a shroud / CR 702.16b protection. At a [`ChoicePoint::AttackTarget`] point it is
/// a defender the attacking player chose (CR 508.1b), not a target (CR 115.1), judged by
/// existence alone. Any other merely CHOSEN player (e.g. a CR 701.34a proliferate choice)
/// is NOT this type; it stays [`TargetPin::Player`] and keeps its existence-only authority.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum AnnouncementSubject {
    Object(DecisionSource),
    Seat(PlayerId),
}

/// Why a subject list is not a legal [`Ranking`]. Both clauses are refused at CONSTRUCTION,
/// which is what makes [`Ranking::head`] infallible — no `Option` leaks into the resolver,
/// and a wire-supplied list fails the LOAD rather than the drive (the same disposition
/// `reject_zero_bound_shortcut_offer` takes for a wire-sourced `deliverable_capacity`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RankingError {
    /// An empty ranking names nobody: there is no head to announce.
    Empty,
    /// CR 601.2c: an announcement names its choice per target. A repeated subject is not an
    /// ordering — it is the same declaration twice, and it would make the tail unreachable.
    DuplicateSubject,
}

impl std::fmt::Display for RankingError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Empty => f.write_str("a ranking must name at least one announcement subject"),
            Self::DuplicateSubject => {
                f.write_str("a ranking must not name the same announcement subject twice")
            }
        }
    }
}

/// CR 732.1 + CR 732.2a: a DECLARED, ORDERED pre-commitment over announcement subjects for
/// ONE slot. A one-element ranking IS the old constant pin; that is the parameterization,
/// and it is why there is no `Ranked` sibling of [`TargetSchedule`].
///
/// ONLY [`Ranking::head`] IS EVER RESOLVED (see `evaluate_schedule`): advancing to a later
/// entry because a game event removed the head would be the conditional action CR 732.2a bars.
/// CR 732.2c therefore makes a longer ranking a proposal certifying a choice nobody takes, and
/// `validate_pins` refuses one at DECLARE time. The type still admits one — a save written
/// before that rule can carry it — so the redaction walk and the wire length bound read the
/// whole list.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "Vec<AnnouncementSubject>")]
pub struct Ranking(Vec<AnnouncementSubject>);

impl Ranking {
    /// The invariant is expressed ONCE, here — and this is the `TryFrom` the
    /// `#[serde(try_from)]` shim runs, so a wire-supplied empty or duplicated list is
    /// refused before any resolver sees it.
    pub fn new(subjects: Vec<AnnouncementSubject>) -> Result<Self, RankingError> {
        if subjects.is_empty() {
            return Err(RankingError::Empty);
        }
        // Sort a view, never the payload: the declared ORDER is the whole point of the type.
        // `Ord` is derived (it has to be — `DecisionTemplate` derives it for deterministic AI
        // action ordering), so this is n·log n on a wire-length-bounded list rather than the
        // quadratic scan a non-`Hash` payload would otherwise force.
        let mut seen: Vec<&AnnouncementSubject> = subjects.iter().collect();
        seen.sort_unstable();
        if seen.windows(2).any(|pair| pair[0] == pair[1]) {
            return Err(RankingError::DuplicateSubject);
        }
        Ok(Self(subjects))
    }

    /// The constant case; every mechanical migration site uses it. Infallible — one element
    /// can violate neither clause.
    pub fn one(subject: AnnouncementSubject) -> Self {
        Self(vec![subject])
    }

    /// The ONLY reader inside `evaluate_schedule` (CR 732.2a: a drive resolves the head and
    /// never advances past it). Infallible by the non-empty invariant `new`/`one` enforce.
    pub fn head(&self) -> &AnnouncementSubject {
        &self.0[0]
    }

    /// The whole list, for the callers that must see past the head without resolving it:
    /// the hidden-source redaction walk (`game::visibility`) and the wire length bound.
    pub fn iter(&self) -> impl Iterator<Item = &AnnouncementSubject> {
        self.0.iter()
    }
}

impl TryFrom<Vec<AnnouncementSubject>> for Ranking {
    type Error = RankingError;

    fn try_from(subjects: Vec<AnnouncementSubject>) -> Result<Self, Self::Error> {
        Self::new(subjects)
    }
}

/// A pinned target. `ByIdentity` re-resolves to a live legal ObjectId each iteration
/// (CR 608.2b); `Scheduled` is an iteration-indexed pure function (CR 732.2a).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum TargetPin {
    ByIdentity(DecisionSource),
    /// A CONSTANT **CHOICE-class** seat (CR 115.10a): this pin answers EVERY firing of its
    /// source within the period with the declared player. A seat is state-independent by
    /// construction — it can never denote "the newest copy" — so no iteration can turn the
    /// pin into the conditional action CR 732.2a forbids.
    ///
    /// # THE TWO CLASSES NOW HAVE TWO SPELLINGS, AND THIS ONE IS THE CHOICE CLASS
    ///
    /// CR 115.10a: "unless that object or player is identified by the word 'target' … it's
    /// not a target". A seat this pin names was CHOSEN, not targeted, so [`resolve_target`]
    /// judges it by `game::players::player_exists_for_choice` — EXISTENCE ONLY. Applying the
    /// targeting-only exclusions (CR 702.11c hexproof / CR 702.18a shroud / CR 702.16b
    /// protection) here would refuse legal CR 732.2a proposals; that over-veto is what
    /// `game::engine`'s `a_shrouded_player_pin_is_still_published_by_the_offer_builder` and
    /// `a_shrouded_seat_is_untargetable_yet_still_choosable_at_the_pin_recheck` (this
    /// module) exist to keep out. Its live in-process producer is the CR 701.34a proliferate
    /// choice (`game::engine::proliferate_pins`).
    ///
    /// A CR 601.2c **TARGET**-class seat is a different question and takes the other
    /// spelling: [`AnnouncementSubject::Seat`] inside a [`Ranking`] inside
    /// [`TargetPin::Scheduled`], judged by `game::targeting::player_is_legal_target`. Both
    /// TARGET-class producers emit that spelling —
    /// `game::engine::announced_target_pins` (the engine's own CR 601.2c
    /// announcement) and `game::interaction::materialize_loop_shortcut_response`
    /// (the human ingress of the same point kind). The spelling and the slot's point ARE the
    /// provenance, so the authority is selected by what the answer IS, never by who submitted
    /// it.
    Player(PlayerId),
    Scheduled(TargetSchedule),
}

impl TargetPin {
    /// CR 400.7 + CR 732.2a: this pin with its object named at whatever incarnation is live, since
    /// a replayed period meets the successor of every object its recorded plays named.
    pub(crate) fn at_live_incarnation(&self) -> TargetPin {
        let mut pin = self.clone();
        if let TargetPin::ByIdentity(YieldTarget::ThisObject { incarnation, .. }) = &mut pin {
            *incarnation = None;
        }
        pin
    }
}

/// CR 732.2a: how the pins are replayed. `Static` (ordering) ignores the iteration
/// index; `Scheduled` (loop shortcut) makes every choice a pure function of it.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum ReplayMode {
    Static,
    Scheduled { count: IterationCount },
}

/// CR 732.2a "a loop that repeats a specified number of times": the repetitions a shortcut
/// proposal names — a count, until a player is at 0 or less life, or without end.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum IterationCount {
    Fixed(u32),
    /// CR 104.4b + CR 732.4: repeat a loop whose in-loop actions are all mandatory with no
    /// ending point; once every player accepts, the game is a draw.
    WithoutEnd,
}

/// CR 732.2a "predictable results / no conditional actions": deterministic,
/// iteration-indexed target variation. EVERY variant is a pure function of
/// (iteration index, live legal set) — NEVER of a prior iteration's OUTCOME. That is
/// enforced BY CONSTRUCTION: no variant carries any prior-outcome/event input, so a
/// "react to what happened" target is unrepresentable (this is what collapses the
/// predictability gate's "no conditional" clause into "total coverage").
///
/// AND THE PURITY INVARIANT IS NARROWER THAN "consults the live set", now that each step
/// carries a [`Ranking`] rather than a single subject: a variant consults the live legal set
/// to **re-bind the declared subject** (CR 400.7); it never uses the live set to
/// **substitute a different subject**. Selecting a different entry because a game event
/// removed the first is exactly the conditional action CR 732.2a bars — which is why
/// `evaluate_schedule` reads a step's [`Ranking::head`] and nothing else.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum TargetSchedule {
    Constant(Ranking),
    RoundRobin(Vec<Ranking>),
    /// Pre-declared switch-over: identity for [start, next-start). The switch point is
    /// FIXED IN ADVANCE (not triggered by an in-loop event), keeping it 732.2a-predictable.
    Piecewise(Vec<(u32, Ranking)>),
    // NOTE (RULED Deferral 2): `IndexedClass { filter: TargetFilter, stride: i32 }` — an
    // iteration-indexed pick from an object class, evaluated via `matches_target_filter`
    // — is deferred to Phase 4/B3, where a live `FilterContext` source exists.
    // `FilterContext::neutral()` silently mis-evaluates Opponent/controller-scoped
    // filters, so shipping it now is a footgun; its real consumer is B3's "bounce
    // successive cards to hand". Deferring it keeps `evaluate_schedule` free of any
    // `filter.rs` dependency in Phase 1.
}

impl TargetSchedule {
    /// CR 732.2a: the ranking this schedule selects at `iter`, a pure function of the index;
    /// `None` when no step covers it.
    pub(crate) fn ranking_at(&self, iter: IterationIndex) -> Option<&Ranking> {
        match self {
            TargetSchedule::Constant(ranking) => Some(ranking),
            TargetSchedule::RoundRobin(schedule) => {
                (!schedule.is_empty()).then(|| &schedule[iter as usize % schedule.len()])
            }
            TargetSchedule::Piecewise(schedule) => schedule
                .iter()
                .filter(|(start, _)| *start <= iter)
                .max_by_key(|(start, _)| *start)
                .map(|(_, ranking)| ranking),
        }
    }
}

/// A pin resolved to concrete live values for one iteration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConcreteDecision {
    /// CR 603.3b + CR 400.7: `slot` is the RECORDED identity this decision answers, and it is
    /// the whole identity — there is no live binding to carry, because by CR 400.7 the object
    /// that asked is not the one standing there at the next repetition.
    Order { slot: DecisionSlot, pos: u8 },
    Targets {
        slot: DecisionSlot,
        targets: Vec<ConcreteTarget>,
    },
    Mode {
        slot: DecisionSlot,
        indices: Vec<usize>,
    },
    MayChoice {
        slot: DecisionSlot,
        take: MayChoiceOption,
    },
    UnlessBreak {
        slot: DecisionSlot,
        pay: UnlessPaymentOption,
    },
    /// CR 608.2d: the copy-through mana color for this iteration (never fails — no state lookup).
    ManaColor {
        slot: DecisionSlot,
        color: ManaColor,
    },
    /// CR 601.2h + CR 702.51a/b: the live-resolved convoke tap-set for this iteration —
    /// `(creature, mana_type)` pairs to feed as `GameAction::TapForConvoke`. Re-bound each
    /// iteration by `select_convoke_taps` in `DetectionFodderFirst` order (CR 702.51a lets the
    /// loop replay tap reproduced fodder rather than a stable-partition engine permanent).
    ConvokeTaps {
        slot: DecisionSlot,
        creatures: Vec<(ObjectId, ManaType)>,
    },
    /// CR 514.1: the cleanup discard, whose cards the replay chooses at the prompt.
    CleanupDiscard { slot: DecisionSlot },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConcreteTarget {
    Object(ObjectId),
    Player(PlayerId),
}

/// Why a replay could not produce a legal concrete decision this iteration. **Selection
/// is by PIN KIND, never by `ReplayMode`** (reviewer G2): a `Static`-mode template can
/// carry `Targets` pins (an ordered AND targeted trigger), so the failure kind is chosen
/// by which pin/target is being resolved, independent of whether the template is
/// `Static` or `Scheduled`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReplayFailure {
    /// CR 608.2b: a TARGET pin no longer resolves to a legal live target (left its zone /
    /// ceased to exist / CR 800.4 + CR 102.1 left the game). Raised whenever a *target* is
    /// illegal-or-absent, in ANY `ReplayMode`. ⇒ abort the auto-shortcut, hand back to
    /// manual.
    ///
    /// Carries the [`TargetPin`] itself rather than a `DecisionSource`: `Player` and
    /// `Scheduled` pins are equally capable of going illegal, and a `DecisionSource` can
    /// name neither. Parameterizing the existing variant keeps ONE "target went illegal"
    /// failure instead of growing a per-pin-kind sibling cluster.
    IllegalTarget { slot: DecisionSlot, pin: TargetPin },
    /// A `RoundRobin`/`Piecewise` schedule has no entry covering this iteration index.
    ScheduleExhausted { slot: DecisionSlot },
    /// CR 702.51b: no legal untapped-creature tap-set covers the live convoke
    /// requirement (the post-affinity locked cost can't be paid by the available
    /// untapped creatures + pool) ⇒ abort the auto-shortcut, hand back to manual.
    UnpayableConvoke { slot: DecisionSlot },
}

/// CR 732.2a + CR 608.2b: resolve every pin to concrete live values for `iteration`.
/// PURE — reads `state`, mutates nothing, dispatches nothing. Iterates
/// `template.decisions` and resolves EACH pin by its OWN kind; **the failure kind is a
/// function of the pin/target kind, NOT of `template.replay`** (reviewer G2).
/// `template.replay` is caller-facing metadata only (`Static` = replay this ordering
/// identically, `iteration` ignored by the pins it carries; `Scheduled { count }` =
/// caller drives `iteration` over `0..count`) and is NOT consulted for failure selection
/// here.
pub fn resolve(
    template: &DecisionTemplate,
    iteration: IterationIndex,
    state: &GameState,
) -> Result<Vec<ConcreteDecision>, ReplayFailure> {
    template
        .decisions
        .iter()
        .map(|pin| resolve_pin(pin, iteration, state))
        .collect()
}

/// CR 732.2a + CR 608.2b: the declared answer THIS prompt occurrence takes, RESOLVED against this
/// iteration's board. A declaration holds one answer per point and CR 732.2a applies it at every
/// occurrence of the point's prompt. The two refusals are different questions: `None` is "the
/// template does not answer this prompt", `Err` is "the pin that answers it is illegal this
/// iteration". Selecting and resolving in ONE call keeps a pin's CR 608.2b re-check on the beat
/// that answers it.
///
/// The CHOICE POINT is supplied by the beat, never hard-coded by the seam.
pub(crate) fn take_answer(
    template: &DecisionTemplate,
    iteration: IterationIndex,
    state: &GameState,
    point: ChoicePoint,
    source_is_the_prompts: impl Fn(&DecisionSource) -> bool,
) -> Option<Result<ConcreteDecision, ReplayFailure>> {
    let selected = template.decisions.iter().find(|pin| {
        let slot = pin.slot();
        slot.point == point && source_is_the_prompts(&slot.source)
    })?;
    Some(resolve_pin(selected, iteration, state))
}

/// Resolve one pin. The failure kind is selected HERE by the pin kind (G2): an absent target
/// yields `IllegalTarget` (CR 608.2b), chosen by where the missing identity sits, not by
/// `ReplayMode`.
fn resolve_pin(
    pin: &PinnedDecision,
    iteration: IterationIndex,
    state: &GameState,
) -> Result<ConcreteDecision, ReplayFailure> {
    match pin {
        // CR 603.3b: replay this source's trigger at its pinned ordering position. The pin
        // does NOT re-bind to a live ability instance, and must not: by CR 400.7 the object
        // that asked is replaced between repetitions of a loop's cycle, so a re-bind would
        // name an object the rules say is not there. The recorded slot IS the identity; the
        // source it names is provenance.
        //
        // WHAT IS LOAD-BEARING AND STILL HOLDS: an `Order` element grants no capability at the
        // `DeclareShortcut` wire, and the ground is `validate_pins`, not a claim about who
        // reads the payload. `validate_pins` returns `PinValidation::NotALoopDecision` for ANY
        // trigger-order pin in a declared template (CR 603.3b), so an ordering payload is readable
        // only on the engine-written record path and never from anything a player submits. No
        // PUBLISHED point carries `ChoicePoint::TriggerOrder` and `pinned_decisions_to_points`
        // mints none, so a trigger-order pin stays unaddressable by a declaration. The record
        // drive's identity-aware `OrderTriggers` arm DOES read an `Order` element's `pos` —
        // from the step's own record, which no player wrote.
        PinnedDecision::Order { slot, pos } => Ok(ConcreteDecision::Order {
            slot: slot.clone(),
            pos: *pos,
        }),
        // CR 608.2b: re-resolve each target to a live legal object THIS iteration.
        PinnedDecision::Targets { slot, targets } => {
            let concrete = targets
                .iter()
                .map(|t| resolve_target(t, slot, iteration, state))
                .collect::<Result<Vec<_>, _>>()?;
            Ok(ConcreteDecision::Targets {
                slot: slot.clone(),
                targets: concrete,
            })
        }
        // CR 700.2 / CR 603.5 / CR 732.6: pure recorded choices — no object to resolve,
        // no per-iteration legality re-check, copied straight through.
        PinnedDecision::Mode { slot, indices } => Ok(ConcreteDecision::Mode {
            slot: slot.clone(),
            indices: indices.clone(),
        }),
        PinnedDecision::MayChoice { slot, take } => Ok(ConcreteDecision::MayChoice {
            slot: slot.clone(),
            take: *take,
        }),
        PinnedDecision::UnlessBreak { slot, pay } => Ok(ConcreteDecision::UnlessBreak {
            slot: slot.clone(),
            pay: *pay,
        }),
        // CR 608.2d: the mana color is latched at record time and copied through unchanged —
        // no object to resolve, no per-iteration legality re-check (a color cannot become
        // illegal), CR 732.2a "predictable results".
        PinnedDecision::ManaColor { slot, color } => Ok(ConcreteDecision::ManaColor {
            slot: slot.clone(),
            color: *color,
        }),
        // CR 601.2h + CR 702.51a/b: re-bind the convoke tap-set LIVE against this
        // iteration's board. The caster + locked remaining cost come from the live
        // `ManaPayment` prompt (CR 601.2f cost-lock); the single-authority selector
        // `select_convoke_taps` picks the minimal deterministic set. A `ConvokeTaps` pin is a
        // loop-replay artifact, so it uses `DetectionFodderFirst`: CR 702.51a makes convoke optional, so the
        // replay MAY tap the reproduced fodder it recreates each period rather than a
        // stable-partition engine permanent (which would drift the CR 732.2a object-growth
        // cover check and suppress a valid loop). No legal set ⇒ `UnpayableConvoke` (CR 702.51b).
        PinnedDecision::ConvokeTaps { slot } => {
            let (player, cost) = match (&state.waiting_for, state.pending_cast.as_ref()) {
                (WaitingFor::ManaPayment { player, .. }, Some(pending)) => {
                    (*player, pending.cost.clone())
                }
                _ => return Err(ReplayFailure::UnpayableConvoke { slot: slot.clone() }),
            };
            match crate::game::mana_payment::select_convoke_taps(
                state,
                player,
                &cost,
                crate::game::mana_payment::ConvokeTapOrder::DetectionFodderFirst,
            ) {
                Some(creatures) => Ok(ConcreteDecision::ConvokeTaps {
                    slot: slot.clone(),
                    creatures,
                }),
                None => Err(ReplayFailure::UnpayableConvoke { slot: slot.clone() }),
            }
        }
        // CR 514.1: no card is latched; the replay's selection chooses them at the prompt.
        PinnedDecision::CleanupDiscard { slot } => {
            Ok(ConcreteDecision::CleanupDiscard { slot: slot.clone() })
        }
    }
}

/// Resolve one target pin. CR 608.2b: a by-identity, player, or scheduled target must
/// still be a legal live target; an absent or departed one is `IllegalTarget`.
fn resolve_target(
    pin: &TargetPin,
    slot: &DecisionSlot,
    iteration: IterationIndex,
    state: &GameState,
) -> Result<ConcreteTarget, ReplayFailure> {
    let illegal = || ReplayFailure::IllegalTarget {
        slot: slot.clone(),
        pin: pin.clone(),
    };
    match pin {
        TargetPin::ByIdentity(source) => resolve_source(source, state)
            .map(ConcreteTarget::Object)
            .ok_or_else(illegal),
        // CR 115.10a + CR 701.34a: this seam answers "may this seat be CHOSEN", not "may it
        // be TARGETED". A proliferate choice is not a target, so the targeting-only
        // exclusions (CR 702.11c hexproof / CR 702.18a shroud / CR 702.16b protection) must
        // NOT be applied here — doing so would refuse a legal CR 732.2a proposal (the
        // over-veto class). Existence is delegated to
        // `game::players::player_exists_for_choice` (CR 800.4 + CR 102.1, phasing per the
        // CR 702.26b MIRROR).
        //
        // AND THE OTHER HALF, so nobody "fixes" this back into the over-veto: declare-path
        // TARGET legality is enforced by `validate_pins`' `legal_targets.contains(..)`
        // against the offer's PUBLISHED set, which `ability_utils::build_target_slots`
        // derives through `targeting::find_legal_targets` →
        // `static_abilities::player_cannot_be_targeted_by`. It is NOT enforced here, and
        // does not need to be.
        //
        // THE RESIDUAL'S DEFERRED FIX SHAPE HAS LANDED FOR THE IN-PROCESS SURFACE: the two
        // classes are distinguishable AT THIS SEAM by (spelling, point). `TargetPin::Player`
        // is the CHOICE class (this arm, existence only); `AnnouncementSubject::Seat` inside a
        // `Ranking` inside `TargetPin::Scheduled` is resolved by the arm below, through
        // `targeting::player_is_legal_target` at a CR 601.2c target point and through
        // existence at a CR 508.1b `ChoicePoint::AttackTarget` point. The engine's announcement producer
        // (`game::engine::announced_target_pins`) and the human ingress of the same point kind
        // (`game::interaction::materialize_loop_shortcut_response`) emit the ranked
        // spelling. So no IN-PROCESS producer can reach this arm with a target any more, and
        // "not live today" is now an enforced property rather than a census result — pinned
        // by `tests/integration/loop_shortcut_seat_pin_census.rs`.
        //
        // OPEN RESIDUAL — the object-growth route, which is why this arm is still not a
        // sufficient authority on its own. INVARIANT: a `TargetPin::Player` must never reach
        // materialization validated only against a legal set derived from the declared pins
        // themselves. `try_offer_object_growth_shortcut` builds its points through
        // `pinned_decisions_to_points`, whose legal sets come FROM the pins, so on that
        // route the offer would ratify its own pin — and CR 732.2a admits only a sequence
        // "that may be legally taken based on the current game state", which a self-derived
        // set cannot establish. That hazard is class-independent: it is about WHERE the
        // legal set came from, not about which spelling the pin uses, so the split narrows
        // this residual's producer surface without closing it.
        //
        // WHAT REMAINS OPEN, PRECISELY — PINS ARRIVE WIRE-SOURCED, and no in-process
        // invariant covers that. A restored offer's `declaration` or a restored proposal's
        // `template` deserializes its decisions verbatim, so a save can still carry a
        // `TargetPin::Player` a foreign writer MEANT as a target. The wire carries the
        // spelling, not the writer's intent, so the split cannot adjudicate that case — it can
        // only make the honest spelling available and make the in-process producers use it.
        // Same class as the wire-sourced `deliverable_capacity` defect
        // `reject_zero_bound_shortcut_offer` closes: a load-seam value the in-process producer
        // census cannot see.
        TargetPin::Player(p) => crate::game::players::player_exists_for_choice(state, *p)
            .then_some(ConcreteTarget::Player(*p))
            .ok_or_else(illegal),
        TargetPin::Scheduled(sched) => evaluate_schedule(sched, slot, iteration, state),
    }
}

/// Re-bind a stored `DecisionSource` to a live battlefield `ObjectId`. The battlefield
/// analogue of `GameState::is_priority_yielded`'s matching arms. KIND-AGNOSTIC: returns
/// `None` on no match, and the CALLER maps that to the pin-kind-appropriate
/// `ReplayFailure` — G2's per-pin-kind failure selection.
///
/// The two `game::engine` slot seams enter through [`resolve_ability_instance`] rather than
/// here; this function is that accessor's BATTLEFIELD DISJUNCT, and it remains the whole answer
/// for the TARGET path ([`resolve_target`]'s `Object` arm and `evaluate_schedule`'s `Object`
/// head), where the battlefield filter IS the CR 608.2b legality re-check.
pub(crate) fn resolve_source(src: &DecisionSource, state: &GameState) -> Option<ObjectId> {
    match src {
        // CR 400.7: bind ONE incarnation — a re-entered permanent bumps `incarnation`
        // and stops matching. A `None` incarnation matches an object that latched none
        // (synthetic/delayed), mirroring `is_priority_yielded`'s `Option == Option`.
        YieldTarget::ThisObject {
            source_id,
            incarnation,
            ..
        } => state
            .objects
            .get(source_id)
            .filter(|o| o.zone == Zone::Battlefield)
            .filter(|o| incarnation.is_none() || *incarnation == Some(o.incarnation))
            .map(|o| o.id),
        // CR 704.5d: bind CARD identity — survives a token source ceasing to exist and
        // matches any live copy. Choose the lowest `ObjectId` deterministically (the
        // inner `u64` is public; no `Ord` derive) so replay is reproducible even though
        // `im::HashMap` iteration order is not.
        YieldTarget::AllCopies { card_id, .. } => state
            .objects
            .values()
            .filter(|o| o.zone == Zone::Battlefield && o.card_id == *card_id)
            .min_by_key(|o| o.id.0)
            .map(|o| o.id),
    }
}

/// CR 608.2b + CR 114.4 + CR 113.6p: re-bind a stored `DecisionSource` to the live ABILITY
/// INSTANCE it identifies — a different question from [`resolve_source`]'s, and the reason
/// this accessor exists rather than a second spelling at each caller.
///
/// THE ONLY SPELLING of that question. Every production asker routes here:
/// `evaluate_schedule`'s `Seat` arm calls it directly, and `game::engine::slot_source_prompted`
/// is the `bool`-valued wrapper every seam in that module asks through — each of them by way of
/// [`take_answer`], which owns the selection. There is no bare `resolve_source` slot comparison
/// left in `game::engine`. Regenerate the asker set with
/// `grep -rn 'resolve_ability_instance\|slot_source_prompted' crates/engine/src/`.
///
/// A *pin's* source identifies a TARGET, so [`resolve_source`] is deliberately
/// BATTLEFIELD-ONLY and that filter IS the CR 608.2b legality re-check: a pinned target that
/// left the battlefield must stop matching, and it must not be widened. A *slot's* source
/// only identifies WHICH ability instance prompts. CR 114.2 puts an EMBLEM — "both owned and
/// controlled by that player" — into the COMMAND zone; that is PLACEMENT. Whether the thing
/// placed there can prompt at all is a separate rule, and it is per ABILITY rather than per
/// object: CR 113.6b, "an ability that states which zones it functions in functions only from
/// those zones". So the command-zone disjunct lives here, scoped to object identity plus the
/// pinned CR 400.7 incarnation, exactly as the battlefield arm is.
///
/// The class this disjunct serves is every command-zone-functioning ability source, not
/// emblems alone — which is why the filter is NOT tightened to `obj.is_emblem`:
///
/// * **emblems** — CR 114.4, "abilities of emblems function in the command zone";
/// * **planes, schemes, conspiracies** — CR 113.6p, whose enumeration is "emblems, plane
///   cards, vanguard cards, scheme cards, and conspiracy cards"; `database::synthesis`'s
///   `synthesize_planechase` / `synthesize_archenemy` / `synthesize_conspiracy` stamp
///   `Zone::Command` onto each such face's triggers and statics;
/// * **phenomena** — CR 901.7, "any abilities of a FACE-UP plane card or phenomenon card in
///   the command zone function from that zone" (CR 113.6p's enumeration does not reach this
///   card type; `synthesize_planechase` covers both faces);
/// * **Eminence commanders** — an ordinary card whose own ability declares its zones, i.e.
///   CR 113.6b again, opted in per definition rather than per card type.
///
/// `game::functioning_abilities` is where that opt-in is read (`active_zones` for a static,
/// `trigger_zones` for a trigger), and it — not this accessor — decides whether an ability
/// functions. A single object can carry a Command-functioning static and Battlefield-only
/// triggers at once, so an object-level zone test could never be the functioning authority;
/// identity is what this accessor selects on.
///
/// RESIDUAL, measured and disclosed rather than closed: the command disjunct is
/// `ThisObject`-only. `AllCopies` matches by CARD identity and is battlefield-only, so a
/// command-zone source spelled by card identity — a conspiracy, an Eminence commander — still
/// resolves `None` and fails closed. Graveyard / exile / hand sources resolve `None` too ⇒
/// every caller fails closed (`game::engine::slot_source_prompted` aborts the drive to manual
/// play; `evaluate_schedule`'s `Seat` arm raises `IllegalTarget`).
pub(crate) fn resolve_ability_instance(
    src: &DecisionSource,
    state: &GameState,
) -> Option<ObjectId> {
    if let Some(id) = resolve_source(src, state) {
        return Some(id);
    }
    let YieldTarget::ThisObject {
        source_id,
        incarnation,
        ..
    } = src
    else {
        return None;
    };
    state
        .objects
        .get(source_id)
        .filter(|o| o.zone == Zone::Command)
        .filter(|o| incarnation.is_none() || *incarnation == Some(o.incarnation))
        .map(|o| o.id)
}

/// CR 732.2a predictability firewall: [`TargetSchedule::ranking_at`]'s EXHAUSTIVE `match` with NO
/// wildcard arm — a future outcome-carrying variant breaks this build (mirrored by the
/// `target_schedule_predictability_firewall_is_exhaustive` test). Every variant is a
/// pure fn of (iteration index, live set); each selects a [`Ranking`], whose HEAD is then
/// re-bound against live state (CR 608.2b).
///
/// HEAD-ONLY, and that is the CR 732.2a clause rather than a simplification: skipping to a
/// later entry because the head became illegal is a conditional action ("the outcome of a
/// game event determines the next action a player takes"). Nothing advances a ranking, so
/// [`schedule_announces_every_declared_subject`] refuses a longer one at declare time.
fn evaluate_schedule(
    sched: &TargetSchedule,
    slot: &DecisionSlot,
    iter: IterationIndex,
    state: &GameState,
) -> Result<ConcreteTarget, ReplayFailure> {
    let ranking = sched
        .ranking_at(iter)
        .ok_or_else(|| ReplayFailure::ScheduleExhausted { slot: slot.clone() })?;
    match ranking.head() {
        // CR 608.2b: a pinned TARGET object must still be a live battlefield object.
        AnnouncementSubject::Object(src) => resolve_source(src, state).map(ConcreteTarget::Object),
        // The point the slot answers selects the seat's authority.
        AnnouncementSubject::Seat(p) => match slot.point {
            // CR 508.1b + CR 115.1: a defender the attacking player CHOSE is not a target, so
            // existence alone judges it.
            ChoicePoint::AttackTarget => crate::game::players::player_exists_for_choice(state, *p)
                .then_some(ConcreteTarget::Player(*p)),
            // CR 601.2c + CR 115.1: at every other point a ranked seat is a TARGET, so it is
            // judged by `targeting::player_is_legal_target` (existence + CR 702.11c hexproof /
            // CR 702.18a shroud / CR 702.16b protection) rather than by existence alone. Its two
            // trailing arguments describe THE ABILITY INSTANCE that would name the seat, not a
            // target object — hence `resolve_ability_instance` (which admits the command zone —
            // CR 114.4 / CR 113.6p) and NOT `resolve_source` (battlefield-only).
            //
            // A `None` ANYWHERE in this chain falls through to the `ok_or_else` below: with no
            // live ability instance the engine cannot certify that the object it would ask the
            // CR 702.11c question about still IS that instance (CR 400.7 / CR 608.2b), and
            // CR 732.1 + CR 732.2a make refusing a shortcut free — "the player with priority MAY
            // suggest a shortcut" is a permission, not an obligation, so no declaration published
            // just means the table plays the loop out manually. (CR 732.2b is the RESPONDER rule
            // — each OTHER player accepting or shortening a proposal that already exists — so it
            // cannot govern a proposer that publishes nothing.) Announcing a target we cannot
            // certify is not free.
            ChoicePoint::AnnouncedTarget
            | ChoicePoint::MayGate
            | ChoicePoint::TriggerOrder
            | ChoicePoint::TapCost
            | ChoicePoint::ProliferateSet
            | ChoicePoint::ResolutionSet
            | ChoicePoint::ManaColor
            | ChoicePoint::ConvokeTaps
            | ChoicePoint::Mode
            | ChoicePoint::UnlessBreak
            | ChoicePoint::ReplacementOrder
            | ChoicePoint::CleanupDiscard => resolve_ability_instance(&slot.source, state)
                .and_then(|src_id| state.objects.get(&src_id).map(|o| (src_id, o.controller)))
                .filter(|(src_id, ctrl)| {
                    crate::game::targeting::player_is_legal_target(state, *p, *src_id, *ctrl)
                })
                .map(|_| ConcreteTarget::Player(*p)),
        },
    }
    .ok_or_else(|| ReplayFailure::IllegalTarget {
        slot: slot.clone(),
        pin: TargetPin::Scheduled(sched.clone()),
    })
}

/// CR 732.2a + CR 732.2c: whether every announcement subject `schedule` declares is one
/// [`evaluate_schedule`] resolves at SOME index. The declare-time dual of that reader, derived
/// from it arm by arm rather than restated — CR 732.2c makes every choice in an accepted
/// proposal a choice that is taken, so a declared subject no index reaches would certify a
/// choice nobody makes.
///
/// * a step's ranking is read through [`Ranking::head`] alone, so an entry past the head is one
///   no count, no range and no schedule shape can make a drive read;
/// * `Piecewise` selects the greatest start at or below the index, and `max_by_key` keeps the
///   LAST of equal maxima, so a segment sharing a start with a later-declared one is selected at
///   no index at all. Distinctness of the starts is therefore the property and their ORDER is no
///   part of it: the comparison SORTS first, or a collision the declared order separates is
///   admitted, and it compares with `!=`, never `<`, or a descending pair is refused although
///   the drive reads both its segments.
///
/// A step the ACCEPTED COUNT does not reach is a DIFFERENT question and not this one: that
/// subject is read at its own index under a longer count, and refusing it is the over-veto
/// [`crate::game::engine::shortcut_validated_range`] exists to remove.
fn schedule_announces_every_declared_subject(schedule: &TargetSchedule) -> bool {
    // Short-circuiting on the SECOND entry: `count() == 1` would walk the whole list to answer
    // a question about one element of it.
    let states_one = |ranking: &Ranking| ranking.iter().nth(1).is_none();
    match schedule {
        TargetSchedule::Constant(ranking) => states_one(ranking),
        TargetSchedule::RoundRobin(steps) => steps.iter().all(states_one),
        TargetSchedule::Piecewise(steps) => {
            let mut starts: Vec<u32> = steps.iter().map(|(start, _)| *start).collect();
            starts.sort_unstable();
            steps.iter().all(|(_, ranking)| states_one(ranking))
                && starts.windows(2).all(|pair| pair[0] != pair[1])
        }
    }
}

/// CR 732.2a firewall: a `Scheduled` template may auto-drive a shortcut only if every
/// free choice in the cycle is pinned (TOTAL COVERAGE).
///
/// CR 732.2a requires a proposal describe "the predictable results of the sequence of
/// choices" and says it "can't include conditional actions, where the outcome of a game event
/// determines the next action a player takes". Pins fix every free choice BEFORE the offer is made,
/// so the sequence the table accepts is the sequence that runs. The two companion gates are
/// `game::period_confirm`'s refusal of a replayed random outcome at its draw, and
/// `analysis::resource::PeriodicDelta::elimination_cascade` predicting every CR 704 threshold
/// crossing the count contains. "No conditional
/// on a prior
/// iteration's outcome" needs NO runtime check — it is unrepresentable in
/// [`TargetSchedule`] by construction (see the type doc); a choice a player could only
/// make reactively is one they cannot pin, which surfaces HERE as an unpinned slot.
/// Per-iteration legality (CR 608.2b) is [`resolve`]'s re-check, run for each iteration
/// up to the count by the caller (later phase).
/// Coverage is per published POINT and KIND-AWARE ([`pin_answers_point`]), not per slot: a
/// pin of a different CR choice kind at a point's slot leaves that point unpinned.
pub fn predictability_gate(
    template: &DecisionTemplate,
    required: &[DecisionPoint],
) -> Result<(), PredictabilityViolation> {
    for point in required {
        if !template
            .decisions
            .iter()
            .any(|pin| pin_answers_point(pin, point))
        {
            return Err(PredictabilityViolation::UnpinnedChoice {
                slot: point.slot.clone(),
            });
        }
    }
    Ok(())
}

impl PinnedDecision {
    /// CR 732.2a: the slot this pin addresses. TOTAL — every variant carries one, so a new
    /// variant build-breaks here rather than defaulting.
    ///
    /// CR 603.3b: an `Order` pin is a choice about the APNAP order simultaneously-triggered
    /// abilities are put on the stack in, not one of the per-iteration choices a CR 732.2a
    /// shortcut declaration answers. That ground is now carried by the POINT rather than by
    /// the absence of a slot: an `Order` pin's slot is minted at
    /// [`ChoicePoint::TriggerOrder`], and no PUBLISHED point carries `TriggerOrder`
    /// (`bounded_cycle_pin_slots_for_window` mints only `AnnouncedTarget` and `MayGate`;
    /// `pinned_decisions_to_points` mints no point for a `TriggerOrder` pin). So the old
    /// collision — a synthesized `{source, index: 0}` letting one ordering pin cover a
    /// published targeting point — is unrepresentable, `TriggerOrder != AnnouncedTarget`
    /// being a type fact rather than a numbering convention.
    pub fn slot(&self) -> &DecisionSlot {
        match self {
            PinnedDecision::Order { slot, .. }
            | PinnedDecision::Targets { slot, .. }
            | PinnedDecision::Mode { slot, .. }
            | PinnedDecision::MayChoice { slot, .. }
            | PinnedDecision::UnlessBreak { slot, .. }
            | PinnedDecision::ManaColor { slot, .. }
            | PinnedDecision::ConvokeTaps { slot }
            | PinnedDecision::CleanupDiscard { slot } => slot,
        }
    }

    /// CR 616.1: the source and place of a replacement-order pin; `None` for any other pin.
    pub(crate) fn replacement_place(&self) -> Option<(&DecisionSource, u8)> {
        match self {
            PinnedDecision::Order { slot, pos } if slot.point == ChoicePoint::ReplacementOrder => {
                Some((&slot.source, *pos))
            }
            PinnedDecision::Order { .. }
            | PinnedDecision::Targets { .. }
            | PinnedDecision::Mode { .. }
            | PinnedDecision::MayChoice { .. }
            | PinnedDecision::UnlessBreak { .. }
            | PinnedDecision::ManaColor { .. }
            | PinnedDecision::ConvokeTaps { .. }
            | PinnedDecision::CleanupDiscard { .. } => None,
        }
    }

    /// CR 732.2a: this choice named as the next occurrence of its source and point after
    /// `earlier`, so a sequence that asks one source the same choice again names each time it
    /// does; `None` once the occurrences outrun the slot's index.
    pub(crate) fn at_occurrence_among(mut self, earlier: &[PinnedDecision]) -> Option<Self> {
        let slot = match &mut self {
            PinnedDecision::Order { slot, .. }
            | PinnedDecision::Targets { slot, .. }
            | PinnedDecision::Mode { slot, .. }
            | PinnedDecision::MayChoice { slot, .. }
            | PinnedDecision::UnlessBreak { slot, .. }
            | PinnedDecision::ManaColor { slot, .. }
            | PinnedDecision::ConvokeTaps { slot }
            | PinnedDecision::CleanupDiscard { slot } => slot,
        };
        let occurrence = earlier
            .iter()
            .map(PinnedDecision::slot)
            .filter(|named| named.source == slot.source && named.point == slot.point)
            .count();
        slot.index = u8::try_from(occurrence).ok()?;
        Some(self)
    }
}

/// CR 732.2a: whether `pin` answers `point` — same slot AND the 1:1 kind peer
/// [`DecisionPointKind`]'s own doc asserts. Exhaustive and wildcard-free over the
/// pin x point-kind product, so a new variant on either enum build-breaks into an explicit
/// decision instead of silently satisfying coverage.
fn pin_answers_point(pin: &PinnedDecision, point: &DecisionPoint) -> bool {
    if pin.slot() != &point.slot {
        return false;
    }
    match (pin, &point.kind) {
        (PinnedDecision::Targets { .. }, DecisionPointKind::Targets { .. })
        | (PinnedDecision::Mode { .. }, DecisionPointKind::Mode { .. })
        | (PinnedDecision::MayChoice { .. }, DecisionPointKind::MayChoice)
        | (PinnedDecision::UnlessBreak { .. }, DecisionPointKind::UnlessBreak)
        | (PinnedDecision::ManaColor { .. }, DecisionPointKind::ManaColor { .. })
        | (PinnedDecision::ConvokeTaps { .. }, DecisionPointKind::ConvokeTaps { .. })
        | (PinnedDecision::CleanupDiscard { .. }, DecisionPointKind::CleanupDiscard)
        | (PinnedDecision::Order { .. }, DecisionPointKind::Order { .. }) => true,
        // A right-slot pin of the wrong kind answers a different question than the point
        // asks. A trigger-order pin is refused by the slot test above, because no published
        // point carries `ChoicePoint::TriggerOrder`.
        (
            PinnedDecision::Order { .. }
            | PinnedDecision::Targets { .. }
            | PinnedDecision::Mode { .. }
            | PinnedDecision::MayChoice { .. }
            | PinnedDecision::UnlessBreak { .. }
            | PinnedDecision::ManaColor { .. }
            | PinnedDecision::ConvokeTaps { .. }
            | PinnedDecision::CleanupDiscard { .. },
            DecisionPointKind::Targets { .. }
            | DecisionPointKind::Mode { .. }
            | DecisionPointKind::MayChoice
            | DecisionPointKind::UnlessBreak
            | DecisionPointKind::ManaColor { .. }
            | DecisionPointKind::ConvokeTaps { .. }
            | DecisionPointKind::CleanupDiscard
            | DecisionPointKind::Order { .. },
        ) => false,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PredictabilityViolation {
    /// CR 732.2a: a cycle choice slot has no matching `PinnedDecision` ⇒ not a
    /// describable predictable sequence ⇒ no auto-resolve.
    UnpinnedChoice { slot: DecisionSlot },
}

/// CR 732.2a + CR 608.2b: why a declared pin is not a LEGAL answer to the offered decision
/// schema. `validate_pins` is the fail-closed VALUE-legality firewall paired with
/// [`predictability_gate`]'s COVERAGE check: the gate proves every offered slot is pinned;
/// this proves every pin's VALUE lies inside the slot's offered legal set at every index the
/// ACCEPTED COUNT will drive. Any violation ⇒
/// the declare handler rejects the shortcut and hands back to manual play (no APNAP, no
/// drive, no crown).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PinValidation {
    /// The pin addresses a slot the offer never exposed (no matching `DecisionPoint`).
    UnexposedSlot { slot: DecisionSlot },
    /// Raised for two reasons, which no production caller tells apart (see
    /// [`declaration_conforms`]'s `bool` return):
    ///
    /// * CR 608.2b — a `Targets` pin resolves to a value outside the slot's offered
    ///   `legal_targets`, or fails to resolve to a live legal object at all;
    /// * CR 732.2c — a `Scheduled` pin declares an announcement no index resolves
    ///   ([`schedule_announces_every_declared_subject`]).
    IllegalPinValue { slot: DecisionSlot },
    /// CR 700.2: a `Mode` pin names an index outside the slot's `available_modes`.
    IllegalModeIndex { slot: DecisionSlot },
    /// CR 603.3b + CR 732.2a: the pin is a trigger-ordering choice, which is not one of the
    /// per-iteration choices a loop declaration answers. It addresses no slot, so it carries
    /// the source rather than a [`DecisionSlot`].
    NotALoopDecision { source: DecisionSource },
    /// CR 732.2a: the pin answers its slot otherwise than the confirmed period did, so it
    /// declares a sequence nobody confirmed.
    DivergesFromRecordedPeriod { slot: DecisionSlot },
}

/// Map a resolved concrete target to its wire-side [`TargetRef`] peer (the read-side
/// schema's `legal_targets` element type).
fn concrete_to_target_ref(t: ConcreteTarget) -> crate::types::ability::TargetRef {
    match t {
        ConcreteTarget::Object(id) => crate::types::ability::TargetRef::Object(id),
        ConcreteTarget::Player(p) => crate::types::ability::TargetRef::Player(p),
    }
}

/// CR 608.2b (B1 schema reification): resolve one pinned target to its live wire-side
/// [`TargetRef`] at `iteration`, for the read-side offer schema (`build_shortcut_schema`). The
/// pinned identity IS its own singleton legal set for a fixed declinable offer (no FE
/// re-selection). `None` if the pin no longer resolves to a live legal object — the drive's
/// per-iteration [`resolve`] is the runtime CR 608.2b backstop that aborts such a broken loop.
pub(crate) fn resolve_target_ref(
    pin: &TargetPin,
    slot: &DecisionSlot,
    iteration: IterationIndex,
    state: &GameState,
) -> Option<crate::types::ability::TargetRef> {
    resolve_target(pin, slot, iteration, state)
        .ok()
        .map(concrete_to_target_ref)
}

/// CR 732.2a + CR 608.2b: the fail-closed VALUE-legality firewall for a declared shortcut.
/// Verifies every pin in `template` is a LEGAL answer to `schema` — each pin's slot is one
/// the offer exposed, and each pin's resolved value lies inside that slot's offered legal
/// set. `validated_range` bounds the iteration indices a scheduled target pin is re-resolved
/// for: every pin is validated at every index in `0..validated_range`. Supplying a range that
/// COVERS the drive is the CALLER's obligation, discharged by
/// `game::engine::shortcut_validated_range`, which reads the range off the declared count
/// rather than off the schedule's own length. EXHAUSTIVE over [`PinnedDecision`] with no
/// wildcard: a CR 616.1 replacement `Order` must name its exposed point's place; a CR 603.3b
/// trigger `Order` is not a loop-declaration point and is refused as `NotALoopDecision`;
/// `ConvokeTaps` must still address an exposed matching point even though its concrete taps are
/// re-bound live by `select_convoke_taps`. Runs once at declare (the board is frozen through Accept); the drive's
/// per-iteration [`resolve`] is the runtime CR 608.2b backstop.
pub fn validate_pins(
    schema: &ShortcutDecisionSchema,
    template: &DecisionTemplate,
    validated_range: IterationIndex,
    state: &GameState,
) -> Result<(), PinValidation> {
    for pin in &template.decisions {
        match pin {
            PinnedDecision::Targets { slot, targets } => {
                let point = schema
                    .points
                    .iter()
                    .find(|p| p.slot == *slot)
                    .ok_or_else(|| PinValidation::UnexposedSlot { slot: slot.clone() })?;
                let DecisionPointKind::Targets {
                    legal_targets,
                    min_targets,
                    max_targets,
                    ..
                } = &point.kind
                else {
                    return Err(PinValidation::IllegalPinValue { slot: slot.clone() });
                };
                if targets.len() < *min_targets as usize || targets.len() > *max_targets as usize {
                    return Err(PinValidation::IllegalPinValue { slot: slot.clone() });
                }
                // CR 608.2b: re-resolve every target at every driven iteration index and
                // require the concrete value to be an offered legal target. A scheduled pin
                // that cannot resolve to a live legal object is itself an illegal value.
                for t in targets {
                    // CR 732.2a + CR 732.2c: a proposal states only announcements the drive
                    // makes. The walk is STRUCTURAL over the pin's schedule — every step's
                    // ranking — and never per resolved index: the loop below visits INDICES and
                    // `resolve_target` answers each with a `ConcreteTarget`, never the
                    // `&Ranking`, so a clause inside it cannot see a step no visited index
                    // selects.
                    if let TargetPin::Scheduled(schedule) = t {
                        if !schedule_announces_every_declared_subject(schedule) {
                            return Err(PinValidation::IllegalPinValue { slot: slot.clone() });
                        }
                    }
                    // CR 732.2b + CR 732.2c: NO `.max(1)` FLOOR. A shortened proposal whose
                    // new ending point is the first deviating choice — CR 732.2b's "that
                    // place becomes the new ending point" — is a ZERO-repetition accepted
                    // proposal, and CR 732.2c makes taking it mandatory, so count 0 must be
                    // representable AND validatable. A floor would validate index 0 of a
                    // range nothing drives, refusing conforming declarations. Validation is
                    // NOT disabled at 0: the slot-exposure (`UnexposedSlot`), pin-kind and
                    // cardinality checks all sit OUTSIDE this loop and still run.
                    //
                    // A `Shorten` at place 0 is exactly that proposal:
                    // `handle_respond_to_shortcut` rewrites the count to `Fixed(0)` and takes
                    // the shortcut, so this is a live shape rather than a merely representable
                    // one.
                    for i in 0..validated_range {
                        let concrete = resolve_target(t, slot, i, state)
                            .map_err(|_| PinValidation::IllegalPinValue { slot: slot.clone() })?;
                        if !legal_targets.contains(&concrete_to_target_ref(concrete)) {
                            return Err(PinValidation::IllegalPinValue { slot: slot.clone() });
                        }
                    }
                }
            }
            PinnedDecision::Mode { slot, indices } => {
                let point = schema
                    .points
                    .iter()
                    .find(|p| p.slot == *slot)
                    .ok_or_else(|| PinValidation::UnexposedSlot { slot: slot.clone() })?;
                let DecisionPointKind::Mode {
                    available_modes,
                    min_modes,
                    max_modes,
                    allow_repeats,
                } = &point.kind
                else {
                    return Err(PinValidation::IllegalModeIndex { slot: slot.clone() });
                };
                if indices.len() < *min_modes as usize
                    || indices.len() > *max_modes as usize
                    || (!allow_repeats
                        && indices
                            .iter()
                            .collect::<std::collections::HashSet<_>>()
                            .len()
                            != indices.len())
                {
                    return Err(PinValidation::IllegalModeIndex { slot: slot.clone() });
                }
                for idx in indices {
                    if !available_modes.contains(idx) {
                        return Err(PinValidation::IllegalModeIndex { slot: slot.clone() });
                    }
                }
            }
            // CR 603.5 / CR 732.6 / CR 608.2d: binary/fixed choices — an exposed matching point
            // is the only legality requirement (the FE renders the value; no per-iteration value
            // set to bound against — a "may" is yes/no, a `ManaColor` is a latched constant).
            PinnedDecision::MayChoice { slot, .. } => {
                let point = schema
                    .points
                    .iter()
                    .find(|point| point.slot == *slot)
                    .ok_or_else(|| PinValidation::UnexposedSlot { slot: slot.clone() })?;
                if !matches!(point.kind, DecisionPointKind::MayChoice) {
                    return Err(PinValidation::IllegalPinValue { slot: slot.clone() });
                }
            }
            PinnedDecision::UnlessBreak { slot, .. } => {
                let point = schema
                    .points
                    .iter()
                    .find(|point| point.slot == *slot)
                    .ok_or_else(|| PinValidation::UnexposedSlot { slot: slot.clone() })?;
                if !matches!(point.kind, DecisionPointKind::UnlessBreak) {
                    return Err(PinValidation::IllegalPinValue { slot: slot.clone() });
                }
            }
            PinnedDecision::ManaColor { slot, color } => {
                let point = schema
                    .points
                    .iter()
                    .find(|point| point.slot == *slot)
                    .ok_or_else(|| PinValidation::UnexposedSlot { slot: slot.clone() })?;
                if !matches!(point.kind, DecisionPointKind::ManaColor { color: offered } if offered == *color)
                {
                    return Err(PinValidation::IllegalPinValue { slot: slot.clone() });
                }
            }
            // CR 702.51a: concrete convoke objects are rebound live, but the declaration must
            // still pin the exact exposed convoke decision slot.
            PinnedDecision::ConvokeTaps { slot } => {
                let point = schema
                    .points
                    .iter()
                    .find(|point| point.slot == *slot)
                    .ok_or_else(|| PinValidation::UnexposedSlot { slot: slot.clone() })?;
                if !matches!(point.kind, DecisionPointKind::ConvokeTaps { .. }) {
                    return Err(PinValidation::IllegalPinValue { slot: slot.clone() });
                }
            }
            // CR 514.1: the discarded cards are chosen live, but the pin must name the exposed
            // cleanup point.
            PinnedDecision::CleanupDiscard { slot } => {
                let point = schema
                    .points
                    .iter()
                    .find(|point| point.slot == *slot)
                    .ok_or_else(|| PinValidation::UnexposedSlot { slot: slot.clone() })?;
                if !matches!(point.kind, DecisionPointKind::CleanupDiscard) {
                    return Err(PinValidation::IllegalPinValue { slot: slot.clone() });
                }
            }
            // CR 616.1: a replacement order addresses its exposed point at that point's place.
            PinnedDecision::Order { slot, pos } if slot.point == ChoicePoint::ReplacementOrder => {
                let point = schema
                    .points
                    .iter()
                    .find(|point| point.slot == *slot)
                    .ok_or_else(|| PinValidation::UnexposedSlot { slot: slot.clone() })?;
                if !matches!(point.kind, DecisionPointKind::Order { pos: at, positions } if at == *pos && *pos < positions)
                {
                    return Err(PinValidation::IllegalPinValue { slot: slot.clone() });
                }
            }
            // CR 603.3b: a trigger-ordering pin is not a loop-declaration point, so it can
            // never be a legal answer here. Refused rather than ignored, which is what keeps
            // it out of `proposal.template`, where `resolve` would still resolve it.
            PinnedDecision::Order { slot, .. } => {
                return Err(PinValidation::NotALoopDecision {
                    source: slot.source.clone(),
                })
            }
        }
    }
    Ok(())
}

/// CR 732.2a: the recorded answer `slot` names; `None` when no answer carries that slot, or more
/// than one does.
pub(crate) fn recorded_answer<'a>(
    recorded: &'a [PinnedDecision],
    slot: &DecisionSlot,
) -> Option<&'a PinnedDecision> {
    let mut named = recorded.iter().filter(|answer| answer.slot() == slot);
    named.next().filter(|_| named.next().is_none())
}

/// CR 732.2a: a recorded take performs `recorded`, the confirmed period's own answers, so a
/// declaration may pin a slot only the way the period answered it. Targets compare by what they
/// resolve to at every driven index, since a recorded pin names its object at a past incarnation
/// (CR 400.7).
///
/// Under an every-repetition signature a `Targets` pin at one of its charged slots is the
/// declaration's own aim, which CR 601.2c lets it choose each repetition (via CR 603.3d), so it
/// is not compared; neither is a defender pin.
pub fn validate_recorded_answers(
    template: &DecisionTemplate,
    recorded: &[PinnedDecision],
    validated_range: IterationIndex,
    per_cycle: Option<&crate::analysis::resource::PeriodSignature>,
    state: &GameState,
) -> Result<(), PinValidation> {
    use crate::analysis::resource::SignatureScope;
    let charged = match per_cycle {
        Some(signature) => match signature.scope {
            SignatureScope::EveryRepetition => signature.period.victim_slot.as_slice(),
            SignatureScope::OneRepetition | SignatureScope::Unbounded => &[],
        },
        None => &[],
    };
    for pin in &template.decisions {
        let slot = pin.slot();
        // CR 508.1b: a defender is the declarer's own choice at each repetition.
        if slot.point == ChoicePoint::AttackTarget
            || matches!(pin, PinnedDecision::Targets { .. })
                && charged.iter().any(|(aimed, _)| aimed == slot)
        {
            continue;
        }
        let agrees = recorded_answer(recorded, slot).is_some_and(|answer| match (pin, answer) {
            (
                PinnedDecision::Targets { targets, .. },
                PinnedDecision::Targets {
                    targets: answered, ..
                },
            ) => {
                targets.len() == answered.len()
                    && (0..validated_range).all(|i| {
                        targets.iter().zip(answered).all(|(declared, answered)| {
                            resolve_target(declared, slot, i, state).is_ok_and(|target| {
                                resolve_target(&answered.at_live_incarnation(), slot, i, state)
                                    == Ok(target)
                            })
                        })
                    })
            }
            _ => pin == answer,
        });
        if !agrees {
            return Err(PinValidation::DivergesFromRecordedPeriod { slot: slot.clone() });
        }
    }
    Ok(())
}

/// CR 732.2a: the offer-side facts the aim conjunct needs and [`ShortcutDecisionSchema`] cannot
/// carry — the certified period the crossings are measured from, whose seat the loop belongs to,
/// and the declaration the offer PUBLISHED.
///
/// `published` is [`crate::analysis::resource::PeriodicDelta::declared_seat_life_charges`]'
/// `observed`, and which USE that authority puts it to depends on the bound it is read at: at
/// `ChargeBound::Ceiling` it is the aim the reserved charge subtracted, and at
/// `ChargeBound::Attributable` — the reading [`aims_survive_the_crossings`] asks for — it is the
/// aim SUBTRACTED OUT of the stream wherever the declaration under test does not make it. Same
/// latch, same field, opposite use, and the reason a term of the stream may depend on it at all:
/// subtracting another declaration's aims is attributable to this one, adding them is not.
/// At [`crate::game::engine`]'s publisher the declaration under validation and the published one
/// are the same template, so that site passes the template it is validating.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AimContext<'a> {
    /// CR 800.4a: whose seat the loop belongs to — the cascade's own bound, since no repetition
    /// follows the proposer's departure.
    pub proposer: PlayerId,
    /// The certified period the crossings are measured from. `None` is a typed absence, not a
    /// default: an offer stating no per-period signature measured no crossing to outlive.
    pub per_cycle: Option<&'a crate::analysis::resource::PeriodSignature>,
    /// The declaration the offer published, snapshotted at offer construction and expiring with
    /// the window.
    pub published: Option<&'a DecisionTemplate>,
}

/// CR 732.2a + CR 102.1: why a declared aim is not a choice this sequence can contain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AimViolation {
    /// At `repetition` the declaration's aim at `seat` resolves, and the cascade taken under that
    /// same declaration removes `seat` at `departure` — strictly earlier, so CR 102.1 leaves
    /// nobody for the choice to name and CR 732.2a's "may be legally taken" is not met.
    AimsAtDepartedSeat {
        repetition: u32,
        seat: PlayerId,
        departure: u32,
    },
}

/// CR 732.2a + CR 102.1: whether every seat this declaration aims at is still one of the people
/// in the game at the repetition it is aimed, under the departure prediction THIS declaration's
/// own choices produce — [`crate::analysis::resource::ChargeBound::Attributable`].
///
/// THE BOUND IS NAMED BECAUSE THE ENGINE TAKES TWO READINGS OF THE CHARGE MODEL and only one of
/// them answers this question. A ceiling charges a seat for every aim SOME conforming declaration
/// could make — including the offer's own pre-announced victim at every repetition this
/// declaration aims elsewhere — so a refusal taken on it refuses a declaration for choices that
/// are not its own, which is not what CR 732.2a's "predictable results of the sequence of
/// choices" quantifies over. The attributable reading subtracts those aims out and lets an
/// unresolved term fall to the ADMITTING side. That is sound here and nowhere else in this
/// chain: a wrongly admitted declaration is caught twice at the drive — CR 704.3's live sweep
/// and the departure verdict — while nothing at all catches a wrongly refused one, which simply loses CR 732.2a's licence
/// with no instrument that says so.
///
/// A departure ON a repetition is admitted — that repetition's choice is made before CR 704.3's
/// sweep removes the seat, the same inclusive reading `game::engine::truncate_to_declared_seats`
/// takes. A departure BEFORE it is not: the choice cannot be made, which is the conditional
/// action CR 732.2a forbids.
///
/// Repetitions are counted from 1 and read at iteration index `repetition - 1`, the convention
/// `truncate_to_declared_seats` shares. The board's own lead
/// (`game::engine::leading_announcement_aims`, the same one the consumption seam reads) decides
/// where an aim LANDS: a slot whose trigger is on top of the stack resolves its declared aim at
/// `repetition` one repetition later (CR 603.3d + CR 601.2c), and CR 608.2b re-checks the target
/// there, so the seat must survive to that landing — or, for an aim the count never resolves, to
/// the count's last repetition.
///
/// Monotone in `validated_range`: a shorter range walks a prefix of the repetitions and the
/// cascade does not depend on the range, so a CR 732.2b shortening can never turn a conforming
/// declaration non-conforming.
pub fn aims_survive_the_crossings(
    points: &[DecisionPoint],
    template: &DecisionTemplate,
    validated_range: IterationIndex,
    aim: AimContext<'_>,
    state: &GameState,
) -> Result<(), AimViolation> {
    // No certified period, so no crossing to outlive. The same posture
    // `game::engine::ConsumptionDerivation::Unsigned` takes at the drive, stated at its own arm
    // rather than folded into the absence below.
    use crate::analysis::resource::SignatureScope;
    let per_cycle = match aim.per_cycle {
        None => return Ok(()),
        Some(signature) => match signature.scope {
            SignatureScope::EveryRepetition => &signature.period,
            // CR 732.2a: a counted take's replay refuses an aim at a departed seat, whole, so no
            // crossing is predicted here.
            SignatureScope::OneRepetition => return Ok(()),
            // CR 732.2a: no producer bounded the count, so no crossing is predicted.
            SignatureScope::Unbounded => return Ok(()),
        },
    };
    // The reduction consumed no living seat, so it measured no threshold and no aim can outlive
    // one. The two absences answer alike; they are kept apart because their grounds differ.
    let leading = crate::game::engine::leading_announcement_aims(state, aim.proposer);
    let Some(cascade) = per_cycle.elimination_cascade(
        state,
        aim.proposer,
        Some(template),
        aim.published,
        points,
        crate::analysis::resource::ChargeBound::Attributable,
        crate::analysis::resource::AnnouncedLead::LeadingRepetition(&leading),
    ) else {
        return Ok(());
    };
    // Well defined by `EliminationCascade`'s own documented invariant: entry repetitions strictly
    // increase and a seat that left on an earlier entry cannot appear in a later one, so no seat
    // is keyed twice.
    let departures: std::collections::BTreeMap<PlayerId, u32> = cascade
        .entries
        .iter()
        .flat_map(|entry| entry.seats.iter().map(|seat| (*seat, entry.repetition)))
        .collect();
    for repetition in 1..=validated_range {
        // An `Err` names no aim at this repetition and the walk continues — the reading
        // `truncate_to_declared_seats` takes at the identical call. Every `Targets` pin over this
        // same range has already been confined by `validate_pins` (the `&&` before this conjunct
        // at `declaration_conforms`), so what is left is a live re-binding of a non-targeting pin,
        // whose failure is the drive's own `resolve` backstop and not an aim question.
        let Ok(decisions) = resolve(template, repetition - 1, state) else {
            continue;
        };
        for decision in &decisions {
            let ConcreteDecision::Targets { targets, slot } = decision else {
                continue;
            };
            let lead = crate::analysis::resource::AnnouncedLead::LeadingRepetition(&leading)
                .repetitions(slot);
            for target in targets {
                // CR 400.7 + CR 608.2b: an object aim is not a seat, and its identity is re-bound
                // per index by the drive's own `resolve`.
                let ConcreteTarget::Player(seat) = target else {
                    continue;
                };
                let landing = repetition + lead;
                if let Some(&departure) = departures.get(seat) {
                    // CR 608.2b: the target is re-checked where it resolves.
                    if departure < landing.min(validated_range) {
                        return Err(AimViolation::AimsAtDepartedSeat {
                            repetition: landing,
                            seat: *seat,
                            departure,
                        });
                    }
                }
            }
        }
    }
    Ok(())
}

/// CR 732.2a: THE SINGLE AUTHORITY for *"is this declaration a legal answer to this offer's
/// schema?"* — [`predictability_gate`]'s COVERAGE half, [`validate_pins`]' VALUE half and
/// [`aims_survive_the_crossings`]' AIM half, run together against `schema.points` itself rather
/// than against a slot projection each caller derives — and, on an offer a confirmed period
/// backs, [`validate_recorded_answers`]' RECORDED half against `recorded`, which is `None` on
/// every other offer.
///
/// Two sites ask that question, each only on an offer whose period carries no performances —
/// `game::engine::handle_declare_shortcut` (the declare firewall) and
/// `game::interaction::materialize_loop_shortcut_response` (the human ingress). The engine's
/// publishers (`build_bounded_declaration`, and the suggestion filter in `bounded_offer_tail`)
/// and the firewall's performed-offer arm (`performance_conforms`) ask its pin half,
/// [`declaration_pins_conform`]; that shared pin predicate is what lets `ai_support::candidates`
/// read `declaration.is_some()` as "the declare handler will take this".
///
/// # The third question, and the layer it belongs to
///
/// [`aims_survive_the_crossings`] asks whether THIS declaration's aims survive the crossings the
/// accepted count contains. That is the declare seam's own question: the offer publishes what
/// SOME legal declaration may specify, and `game::engine::shortcut_consumption_bound` re-derives
/// its own bound on the board the drive runs against, so neither trusts a number the other
/// states. The walk reads `schema.points` — the offer's REAL per-slot legal sets — which is
/// narrower than the union the consumption seam synthesizes, so a declaration admitted here can
/// still be stopped short at the drive; that is the layering rather than a divergence. The two
/// seams also read the charge model in OPPOSITE directions, which is that same layering: the
/// publisher and the drivability gate take
/// [`crate::analysis::resource::ChargeBound::Ceiling`], where an over-charge only lowers a count,
/// while this walk takes `Attributable`, where a refusal rests on this declaration's own
/// choices.
///
/// # `validated_range` stays a parameter
///
/// Both callers pass `game::engine::shortcut_validated_range(&count, template)`, the range the
/// ACCEPTED COUNT will drive. [`declaration_pins_conform`], which this delegates to, is also
/// called by the bounded publishers over the declaration's own count and the suggestion's count,
/// neither of which is the widest count a declarer may name (that is `deliverable_capacity`).
/// Ranges nest — `0..n` re-checks are a superset of `0..m` for `m <= n` — so a publisher's
/// narrower range is sound only because the handler re-validates at the count actually named.
///
/// # Returns `bool`, deliberately
///
/// Both callers discard the failure KIND (they already spelled `.is_err() || .is_err()`)
/// and their dispositions have nothing in common: manual-play handback via
/// `hand_back_shortcut` and `InteractionReasonCode::ConstraintUnsatisfied`. A union error type
/// would have no reader. [`predictability_gate`] and
/// [`validate_pins`] stay public and typed for the rows that assert on the specific violation.
pub fn declaration_conforms(
    schema: &ShortcutDecisionSchema,
    template: &DecisionTemplate,
    validated_range: IterationIndex,
    aim: AimContext<'_>,
    recorded: Option<&[PinnedDecision]>,
    state: &GameState,
) -> bool {
    // The aim walk runs LAST so it only ever sees a declaration whose pins already resolve over
    // this range: `validate_pins` has confined every `Targets` pin to the offer's published legal
    // set at every index the count reaches, which is what makes the walk's `Err` arm a statement
    // about non-targeting pins rather than a hole.
    declaration_pins_conform(
        schema,
        template,
        validated_range,
        aim.per_cycle,
        recorded,
        state,
    ) && aims_survive_the_crossings(&schema.points, template, validated_range, aim, state).is_ok()
}

/// CR 732.2a: [`declaration_conforms`] less its aim walk — coverage, pin legality and agreement
/// with the recorded answers. On an offer whose period was performed, what a declaration reaches
/// is performed rather than modelled, so its callers ask the performance instead of the walk.
pub fn declaration_pins_conform(
    schema: &ShortcutDecisionSchema,
    template: &DecisionTemplate,
    validated_range: IterationIndex,
    per_cycle: Option<&crate::analysis::resource::PeriodSignature>,
    recorded: Option<&[PinnedDecision]>,
    state: &GameState,
) -> bool {
    predictability_gate(template, &schema.points).is_ok()
        && validate_pins(schema, template, validated_range, state).is_ok()
        && recorded.is_none_or(|recorded| {
            validate_recorded_answers(template, recorded, validated_range, per_cycle, state).is_ok()
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::game_object::GameObject;
    use crate::types::identifiers::CardId;

    fn this_obj(id: u64, inc: Option<u64>) -> DecisionSource {
        YieldTarget::ThisObject {
            source_id: ObjectId(id),
            incarnation: inc,
            trigger_description: None,
        }
    }

    fn all_copies(card_id: u64) -> DecisionSource {
        YieldTarget::AllCopies {
            card_id: CardId(card_id),
            trigger_description: None,
        }
    }

    #[test]
    fn decision_group_key_covers_exact_source_multiplicities() {
        let a = this_obj(10, Some(3));
        let b = this_obj(20, Some(1));
        let mut group = vec![a.clone(); 256];
        group.insert(64, b.clone());
        let kind = DecisionKind::TriggerOrdering;
        let key = DecisionGroupKey::from_sources(&group, kind);
        assert_eq!(
            serde_json::to_value(&key.sources).unwrap(),
            serde_json::json!([[a, 256], [b, 1]])
        );
        assert!(key.covers(&group));
        assert!(key.covers(&group[1..]));

        let smaller = DecisionGroupKey::from_sources(&group[1..], kind);
        assert!(!smaller.covers(&group));
        group.reverse();
        assert_eq!(DecisionGroupKey::from_sources(&group, kind), key);

        assert!(!key.covers(&vec![a.clone(); 257]));
        assert!(!key.covers(&vec![a; 512]));
        assert!(!key.covers(&[b.clone(), b]));
        assert!(!key.covers(&[this_obj(10, Some(4))]));
    }

    #[test]
    fn decision_group_key_json_preserves_legacy_and_large_counts() {
        let legacy = serde_json::json!({
            "sources": [[{"ThisObject": {"source_id": 10, "incarnation": 3}}, 255]],
            "kind": "TriggerOrdering"
        });
        let source = this_obj(10, Some(3));
        let key: DecisionGroupKey = serde_json::from_value(legacy.clone()).unwrap();
        assert_eq!(key.sources, vec![(source.clone(), 255)]);
        assert_eq!(serde_json::to_value(key).unwrap(), legacy);

        let large =
            DecisionGroupKey::from_sources(&vec![source; 256], DecisionKind::TriggerOrdering);
        let json = serde_json::to_value(&large).unwrap();
        assert_eq!(json["sources"][0][1], 256);
        assert_eq!(
            serde_json::from_value::<DecisionGroupKey>(json).unwrap(),
            large
        );
    }

    /// The one-element ranking every pre-parameterization schedule site now spells: a
    /// `Ranking::one(Object(src))` IS the old `Constant(src)`, which is the migration.
    fn obj_rank(src: DecisionSource) -> Ranking {
        Ranking::one(AnnouncementSubject::Object(src))
    }

    fn seat_rank(player: PlayerId) -> Ranking {
        Ranking::one(AnnouncementSubject::Seat(player))
    }

    /// CR 732.2a: on one board a template's resolution changes with the iteration index only
    /// where [`DecisionTemplate::resolution_change_points`] says it may. Each row resolves its
    /// template at twelve successive indices through [`resolve`] itself: between two listed
    /// points every index answers as the one before it, a piecewise schedule answers differently
    /// across each of its starts, and a round robin of two, which has no finite list, answers
    /// differently at successive indices.
    #[test]
    fn a_resolution_changes_only_at_its_change_points() {
        let mut state = GameState::new_two_player(7);
        bf_object(&mut state, 10, 100, 0);
        bf_object(&mut state, 11, 101, 0);
        let ten = || obj_rank(this_obj(10, None));
        let eleven = || obj_rank(this_obj(11, None));
        let targets = |source: u64, pin: TargetPin| PinnedDecision::Targets {
            slot: DecisionSlot::first(this_obj(source, None), ChoicePoint::AnnouncedTarget),
            targets: vec![pin],
        };
        let template = |decisions: Vec<PinnedDecision>| DecisionTemplate {
            owner: PlayerId(0),
            decisions,
            replay: ReplayMode::Static,
            key: tri_key(),
        };
        let scheduled = |schedule: TargetSchedule| TargetPin::Scheduled(schedule);
        // (name, template, its change points)
        let rows: Vec<(&str, DecisionTemplate, Option<Vec<IterationIndex>>)> = vec![
            (
                "no scheduled pin",
                template(vec![
                    targets(10, TargetPin::ByIdentity(this_obj(10, None))),
                    targets(11, TargetPin::Player(PlayerId(1))),
                    PinnedDecision::Order {
                        slot: DecisionSlot::first(this_obj(11, None), ChoicePoint::TriggerOrder),
                        pos: 0,
                    },
                ]),
                Some(vec![]),
            ),
            (
                "a constant schedule",
                template(vec![targets(
                    10,
                    scheduled(TargetSchedule::Constant(ten())),
                )]),
                Some(vec![]),
            ),
            (
                "a round robin of one",
                template(vec![targets(
                    10,
                    scheduled(TargetSchedule::RoundRobin(vec![ten()])),
                )]),
                Some(vec![]),
            ),
            (
                "a piecewise schedule",
                template(vec![targets(
                    10,
                    scheduled(TargetSchedule::Piecewise(vec![(2, ten()), (5, eleven())])),
                )]),
                Some(vec![2, 5]),
            ),
            (
                "two piecewise schedules",
                template(vec![
                    targets(
                        10,
                        scheduled(TargetSchedule::Piecewise(vec![(0, ten()), (3, eleven())])),
                    ),
                    targets(
                        11,
                        scheduled(TargetSchedule::Piecewise(vec![(0, eleven()), (7, ten())])),
                    ),
                ]),
                Some(vec![0, 3, 7]),
            ),
            (
                "a round robin of two",
                template(vec![targets(
                    10,
                    scheduled(TargetSchedule::RoundRobin(vec![ten(), eleven()])),
                )]),
                None,
            ),
        ];
        for (name, template, expected) in rows {
            let points = template.resolution_change_points();
            assert_eq!(
                points
                    .as_ref()
                    .map(|points| points.iter().copied().collect::<Vec<_>>()),
                expected,
                "{name}: the change points"
            );
            let resolved: Vec<_> = (0..12)
                .map(|index| resolve(&template, index, &state))
                .collect();
            assert!(
                resolved.iter().any(Result::is_ok),
                "REACH-GUARD {name}: some index resolves to a live target"
            );
            match points {
                Some(points) => {
                    for index in 1..12usize {
                        let listed = points.contains(&(index as IterationIndex));
                        assert_eq!(
                            resolved[index] != resolved[index - 1],
                            listed,
                            "{name}: index {index} answers differently than the one before it \
                             exactly where a change point is listed"
                        );
                    }
                }
                None => assert_ne!(
                    resolved[0], resolved[1],
                    "{name}: successive indices answer differently"
                ),
            }
        }
    }

    /// T6: `DecisionPointKind` serializes externally tagged (`{"ConvokeTaps":{...}}`) — the
    /// FE-consumable JSON shape the WASM bridge passes through — and round-trips equal. Revert:
    /// switching the enum to internal/adjacent tagging changes the top-level key and fails.
    #[test]
    fn decision_point_kind_convoke_taps_serde_shape() {
        let kind = DecisionPointKind::ConvokeTaps {
            tappable: vec![ObjectId(2), ObjectId(5)],
        };
        let json = serde_json::to_value(&kind).expect("serialize");
        assert_eq!(
            json,
            serde_json::json!({ "ConvokeTaps": { "tappable": [2, 5] } })
        );
        let back: DecisionPointKind = serde_json::from_value(json).expect("deserialize");
        assert_eq!(back, kind);
    }

    /// T6: a full `ShortcutDecisionSchema` carrying a `Targets` point round-trips equal, and the
    /// hand-impl `Default` is the forward-compat deser seed the `#[serde(default)]` needs.
    #[test]
    fn shortcut_decision_schema_round_trips_and_defaults() {
        let schema = ShortcutDecisionSchema {
            suggested_declaration: None,
            leading_aims: Vec::new(),
            iteration_count: IterationCount::WithoutEnd,
            // BOTH published answers, each deliberately distinct from its own default: a
            // round-trip carrying a default would pass even if that field were dropped from
            // the wire. They are also distinct from EACH OTHER, so a wire that serialized one
            // under both keys cannot pass either.
            repetition_bound: crate::analysis::decision_template::RepetitionBound::Measured,
            deliverable_capacity: 23,
            headroom: RepresentableHeadroom::Measured,
            points: vec![DecisionPoint {
                slot: DecisionSlot {
                    source: all_copies(7),
                    point: ChoicePoint::AnnouncedTarget,
                    index: 0,
                },
                kind: DecisionPointKind::Targets {
                    legal_targets: vec![
                        crate::types::ability::TargetRef::Object(ObjectId(3)),
                        crate::types::ability::TargetRef::Player(PlayerId(1)),
                    ],
                    min_targets: 1,
                    max_targets: 2,
                    ordered: true,
                },
            }],
            convoke_tappable_count: 2,
        };
        let json = serde_json::to_value(&schema).expect("serialize");
        assert_eq!(
            json["repetition_bound"], "Measured",
            "the measured state must reach the wire as a key — a field that is never \
             serialized would silently decode as UNMEASURED on every reload"
        );
        assert_eq!(
            json["deliverable_capacity"], 23,
            "the deliverable capacity must reach the wire — a `#[serde(default)]` field that \
             is never serialized would silently reset to the budget on every reload"
        );
        assert_eq!(
            json["headroom"], "Measured",
            "the headroom measurement must reach the wire — an offer with neither signature nor \
             period cannot be measured again, so a dropped key would decode every reload as \
             unmeasured"
        );
        let back: ShortcutDecisionSchema = serde_json::from_value(json).expect("deserialize");
        assert_eq!(back, schema);
        assert_eq!(
            ShortcutDecisionSchema::default(),
            ShortcutDecisionSchema {
                suggested_declaration: None,
                leading_aims: Vec::new(),
                iteration_count: IterationCount::Fixed(0),
                repetition_bound: crate::analysis::decision_template::RepetitionBound::Unmeasured,
                deliverable_capacity: crate::game::engine::MAX_SHORTCUT_CYCLES,
                headroom: RepresentableHeadroom::Unmeasured,
                points: vec![],
                convoke_tappable_count: 0,
            }
        );
        // A save carrying NEITHER key — every snapshot written before the split, and the one
        // shape a per-field default has to answer on its own — decodes to the absence and the
        // budget. Recovering a pre-split save's BOUNDEDNESS from its legacy key is the
        // migration chain's job, not this default's.
        let mut legacy = serde_json::to_value(ShortcutDecisionSchema::default()).unwrap();
        let fields = legacy
            .as_object_mut()
            .expect("schema serializes as an object");
        fields.remove("repetition_bound");
        fields.remove("deliverable_capacity");
        fields.remove("headroom");
        let decoded = serde_json::from_value::<ShortcutDecisionSchema>(legacy)
            .expect("a pre-split snapshot still deserializes");
        assert_eq!(
            decoded.repetition_bound,
            crate::analysis::decision_template::RepetitionBound::Unmeasured
        );
        assert_eq!(
            decoded.headroom,
            RepresentableHeadroom::Unmeasured,
            "a predecessor's schema states no headroom measurement"
        );
        assert!(!decoded.is_bounded());
        assert_eq!(
            decoded.deliverable_capacity,
            crate::game::engine::MAX_SHORTCUT_CYCLES
        );
    }

    /// Phase-1 `resolve`/gate tests don't consult `key`; give every template an empty
    /// `TriggerOrdering` key so the shape compiles.
    fn tri_key() -> DecisionGroupKey {
        DecisionGroupKey {
            sources: vec![],
            kind: DecisionKind::TriggerOrdering,
        }
    }

    /// Insert a battlefield object with the given storage id / card id / incarnation.
    fn bf_object(state: &mut GameState, id: u64, card_id: u64, incarnation: u64) {
        let oid = ObjectId(id);
        let mut o = GameObject::new(
            oid,
            CardId(card_id),
            PlayerId(0),
            "Combo Piece".to_string(),
            Zone::Battlefield,
        );
        o.incarnation = incarnation;
        state.objects.insert(oid, o);
    }

    /// The source an `Order` element names — read off the RECORDED slot, since the element
    /// carries no re-bound live id (CR 400.7).
    fn order_source(out: &ConcreteDecision) -> ObjectId {
        match out {
            ConcreteDecision::Order { slot, .. } => match &slot.source {
                YieldTarget::ThisObject { source_id, .. } => *source_id,
                other => panic!("expected a ThisObject slot source, got {other:?}"),
            },
            other => panic!("expected Order, got {other:?}"),
        }
    }

    fn targeted_object(out: &ConcreteDecision) -> ObjectId {
        match out {
            ConcreteDecision::Targets { targets, .. } => match targets[0] {
                ConcreteTarget::Object(id) => id,
                ConcreteTarget::Player(_) => panic!("expected an object target"),
            },
            other => panic!("expected Targets, got {other:?}"),
        }
    }

    /// T1: a `Static` template of 3 `Order` pins over 3 battlefield objects replays the
    /// pins IN THE PINNED ORDER, each mapped to its live `ObjectId`. Discriminator: a
    /// different pin order yields a different output vector — output tracks the pinned
    /// order, not a fixed/sorted order.
    #[test]
    fn static_template_reproduces_order() {
        let mut state = GameState::new_two_player(7);
        bf_object(&mut state, 10, 10, 0);
        bf_object(&mut state, 11, 11, 0);
        bf_object(&mut state, 12, 12, 0);

        let template = DecisionTemplate {
            owner: PlayerId(0),
            decisions: vec![
                PinnedDecision::Order {
                    slot: DecisionSlot::first(this_obj(12, None), ChoicePoint::TriggerOrder),
                    pos: 0,
                },
                PinnedDecision::Order {
                    slot: DecisionSlot::first(this_obj(10, None), ChoicePoint::TriggerOrder),
                    pos: 1,
                },
                PinnedDecision::Order {
                    slot: DecisionSlot::first(this_obj(11, None), ChoicePoint::TriggerOrder),
                    pos: 2,
                },
            ],
            replay: ReplayMode::Static,
            key: tri_key(),
        };
        let out = resolve(&template, 0, &state).expect("all sources live");
        let ids: Vec<ObjectId> = out.iter().map(order_source).collect();
        assert_eq!(
            ids,
            vec![ObjectId(12), ObjectId(10), ObjectId(11)],
            "resolve preserves the pinned decision order and maps each source to its id"
        );
        // pos threads through untouched.
        let poses: Vec<u8> = out
            .iter()
            .map(|d| match d {
                ConcreteDecision::Order { pos, .. } => *pos,
                _ => unreachable!(),
            })
            .collect();
        assert_eq!(poses, vec![0, 1, 2]);

        // DISCRIMINATOR: a re-ordered template produces a different output vector.
        let reordered = DecisionTemplate {
            owner: PlayerId(0),
            decisions: vec![
                PinnedDecision::Order {
                    slot: DecisionSlot::first(this_obj(10, None), ChoicePoint::TriggerOrder),
                    pos: 0,
                },
                PinnedDecision::Order {
                    slot: DecisionSlot::first(this_obj(11, None), ChoicePoint::TriggerOrder),
                    pos: 1,
                },
                PinnedDecision::Order {
                    slot: DecisionSlot::first(this_obj(12, None), ChoicePoint::TriggerOrder),
                    pos: 2,
                },
            ],
            replay: ReplayMode::Static,
            key: tri_key(),
        };
        let ids2: Vec<ObjectId> = resolve(&reordered, 0, &state)
            .unwrap()
            .iter()
            .map(order_source)
            .collect();
        assert_ne!(
            ids, ids2,
            "output order tracks the pinned order, not a fixed/sorted order"
        );
    }

    /// T2: a `RoundRobin([A,B])` schedule cycles A,B,A,B across iterations 0..4, each
    /// re-bound to a live id. Discriminator: iter1 ≠ iter0 (a Constant impl would give
    /// A,A,A,A) and iter2 == iter0 (the cycle wraps).
    #[test]
    fn scheduled_roundrobin_cycles_targets() {
        let mut state = GameState::new_two_player(7);
        bf_object(&mut state, 20, 20, 0);
        bf_object(&mut state, 21, 21, 0);

        let slot = DecisionSlot {
            source: this_obj(99, None),
            point: ChoicePoint::AnnouncedTarget,
            index: 0,
        };
        let template = DecisionTemplate {
            owner: PlayerId(0),
            decisions: vec![PinnedDecision::Targets {
                slot,
                targets: vec![TargetPin::Scheduled(TargetSchedule::RoundRobin(vec![
                    obj_rank(this_obj(20, None)),
                    obj_rank(this_obj(21, None)),
                ]))],
            }],
            replay: ReplayMode::Scheduled {
                count: IterationCount::Fixed(4),
            },
            key: tri_key(),
        };
        let at = |it: u32| targeted_object(&resolve(&template, it, &state).unwrap()[0]);
        assert_eq!(at(0), ObjectId(20));
        assert_eq!(at(1), ObjectId(21));
        assert_eq!(at(2), ObjectId(20));
        assert_eq!(at(3), ObjectId(21));
        assert_ne!(at(1), at(0), "a Constant impl (A,A,A,A) would fail this");
        assert_eq!(at(2), at(0), "the round-robin wraps at len");
    }

    /// FIX-1 (CR 608.2d): a `ManaColor` pin resolves COPY-THROUGH to `ConcreteDecision::ManaColor`
    /// with the SAME latched color and slot, at every iteration — no state lookup, never fails
    /// (a color cannot become illegal, CR 732.2a "predictable results"). Revert-probe: if
    /// `resolve_pin`'s ManaColor arm dropped the pin or mutated the color/slot, this flips.
    #[test]
    fn resolve_mana_color_pin_copies_through() {
        let state = GameState::new_two_player(7);
        let slot = DecisionSlot {
            source: this_obj(404, None),
            point: ChoicePoint::ManaColor,
            index: 0,
        };
        let template = DecisionTemplate {
            owner: PlayerId(0),
            decisions: vec![PinnedDecision::ManaColor {
                slot: slot.clone(),
                color: ManaColor::Blue,
            }],
            replay: ReplayMode::Scheduled {
                count: IterationCount::Fixed(2),
            },
            key: tri_key(),
        };
        for it in 0..3 {
            let got = resolve(&template, it, &state).expect("copy-through never fails");
            assert_eq!(got.len(), 1, "iteration {it}: one resolved decision");
            assert_eq!(
                got[0],
                ConcreteDecision::ManaColor {
                    slot: slot.clone(),
                    color: ManaColor::Blue,
                },
                "iteration {it}: the latched Blue is copied through unchanged"
            );
        }
    }

    /// T4: a `Piecewise([(0,A),(2,B)])` schedule holds A for iters 0,1 and switches to B
    /// at exactly iter 2. AND a `Piecewise([(1,A)])` with no entry covering iter 0 ⇒
    /// `ScheduleExhausted` — the non-vacuous exhaustion path (formerly exercised by the
    /// deferred T3).
    #[test]
    fn scheduled_piecewise_switches() {
        let mut state = GameState::new_two_player(7);
        bf_object(&mut state, 20, 20, 0);
        bf_object(&mut state, 21, 21, 0);

        let slot = DecisionSlot {
            source: this_obj(99, None),
            point: ChoicePoint::AnnouncedTarget,
            index: 0,
        };
        let template = DecisionTemplate {
            owner: PlayerId(0),
            decisions: vec![PinnedDecision::Targets {
                slot: slot.clone(),
                targets: vec![TargetPin::Scheduled(TargetSchedule::Piecewise(vec![
                    (0, obj_rank(this_obj(20, None))),
                    (2, obj_rank(this_obj(21, None))),
                ]))],
            }],
            replay: ReplayMode::Scheduled {
                count: IterationCount::Fixed(4),
            },
            key: tri_key(),
        };
        let at = |it: u32| targeted_object(&resolve(&template, it, &state).unwrap()[0]);
        assert_eq!(at(0), ObjectId(20));
        assert_eq!(at(1), ObjectId(20), "still A just before the switch");
        assert_eq!(at(2), ObjectId(21), "switches to B at exactly iter 2");
        assert_eq!(at(3), ObjectId(21));

        // No entry covers iter 0 (earliest start=1 > 0) ⇒ ScheduleExhausted.
        let uncovered = DecisionTemplate {
            owner: PlayerId(0),
            decisions: vec![PinnedDecision::Targets {
                slot,
                targets: vec![TargetPin::Scheduled(TargetSchedule::Piecewise(vec![(
                    1,
                    obj_rank(this_obj(20, None)),
                )]))],
            }],
            replay: ReplayMode::Scheduled {
                count: IterationCount::Fixed(1),
            },
            key: tri_key(),
        };
        assert!(matches!(
            resolve(&uncovered, 0, &state).unwrap_err(),
            ReplayFailure::ScheduleExhausted { .. }
        ));
    }

    /// T5 (G2): a **`Static`**-mode template whose `Targets` `ByIdentity` target has left
    /// the battlefield yields `IllegalTarget` (CR 608.2b) — failure selection is by PIN
    /// KIND, not `ReplayMode`. Control (target present) ⇒ Ok.
    #[test]
    fn static_targets_pin_removed_target_yields_illegal_target_608_2b() {
        let src = this_obj(30, Some(1));
        let template = DecisionTemplate {
            owner: PlayerId(0),
            decisions: vec![PinnedDecision::Targets {
                slot: DecisionSlot {
                    source: src.clone(),
                    point: ChoicePoint::AnnouncedTarget,
                    index: 0,
                },
                targets: vec![TargetPin::ByIdentity(src)],
            }],
            replay: ReplayMode::Static,
            key: tri_key(),
        };
        // Target absent.
        let absent = GameState::new_two_player(7);
        let err = resolve(&template, 0, &absent).unwrap_err();
        assert!(matches!(err, ReplayFailure::IllegalTarget { .. }));
        // Control: target present ⇒ Ok (not a silent stale id).
        let mut present = GameState::new_two_player(7);
        bf_object(&mut present, 30, 30, 1);
        assert!(resolve(&template, 0, &present).is_ok());
    }

    /// CR 800.4 + CR 102.1 + CR 608.2b: a `TargetPin::Player` aimed at a seat that has LEFT
    /// THE GAME is no longer one of the people in the game, so it is not choosable and the
    /// per-iteration re-check must raise `IllegalTarget{pin}`. Both this seam and
    /// `game::targeting`'s legal-set enumeration now SHARE that existence authority —
    /// `game::players::player_exists_for_choice`, reached here directly and there through
    /// `targeting::player_is_legal_target` — so this is one authority consulted twice, not
    /// two implementations mirroring each other. (NOT CR 800.4a, which governs a departed
    /// player's objects, control effects and priority rather than choice legality.)
    /// This row is the sole owner of `IllegalTarget{pin}` for the `Player` kind, and it is
    /// reachable by construction.
    ///
    /// MATCHED PAIR, one variable (`is_eliminated`): the LIVE half resolves, the DEAD half
    /// fails. Only the ABSOLUTE expectations discriminate — a parity assertion against the
    /// targeting side would be vacuous now that both sides call one function, since
    /// deleting a conjunct moves both together. REVERT-PROBE: drop the `!is_eliminated`
    /// conjunct inside `player_exists_for_choice` (via `is_alive`) ⇒ the dead half
    /// resolves ⇒ FAILS.
    #[test]
    fn a_dead_player_pin_is_illegal() {
        let pin_slot = DecisionSlot {
            source: this_obj(70, Some(0)),
            point: ChoicePoint::AnnouncedTarget,
            index: 0,
        };
        let template = |victim: u8| DecisionTemplate {
            owner: PlayerId(0),
            decisions: vec![PinnedDecision::Targets {
                slot: pin_slot.clone(),
                targets: vec![TargetPin::Player(PlayerId(victim))],
            }],
            replay: ReplayMode::Scheduled {
                count: IterationCount::Fixed(1),
            },
            key: tri_key(),
        };

        // LIVE half — the positive reach-guard: nothing upstream of the liveness check
        // rejects this pin, so the dead half's failure is attributable to liveness alone.
        let live = GameState::new_two_player(7);
        assert!(!live.players[1].is_eliminated, "fixture: P1 starts alive");
        assert_eq!(
            resolve(&template(1), 0, &live).unwrap(),
            vec![ConcreteDecision::Targets {
                slot: pin_slot.clone(),
                targets: vec![ConcreteTarget::Player(PlayerId(1))],
            }],
            "a live player pin resolves unchanged"
        );

        // DEAD half — the identical board with exactly one field flipped.
        let mut dead = live.clone();
        dead.players[1].is_eliminated = true;
        let err = resolve(&template(1), 0, &dead).unwrap_err();
        assert_eq!(
            err,
            ReplayFailure::IllegalTarget {
                slot: pin_slot,
                pin: TargetPin::Player(PlayerId(1)),
            },
            "CR 800.4 + CR 102.1: a departed seat is no longer one of the people in the \
             game, so it is not choosable — and the failure NAMES the pin, which a \
             `source: DecisionSource` payload could not express"
        );
    }

    /// R1 — CR 115.10a + the CR 702.26b MIRROR: a `TargetPin::Player` aimed at a
    /// PHASED-OUT seat also fails the per-iteration re-check. At HEAD this seam checked
    /// `is_alive` only, so a phased-out seat resolved here and was killed (or not) further
    /// downstream; routing it through `game::players::player_exists_for_choice` makes the
    /// EXISTENCE half one authority for both halves of "no longer there".
    ///
    /// MATCHED PAIR, one variable (the phasing transition): the PHASED-IN half resolves,
    /// the PHASED-OUT half fails. The phased-in half is the positive reach-guard — it
    /// proves nothing upstream of the existence check rejects this pin, so the other
    /// half's failure is attributable to phasing alone. The transition itself is asserted
    /// (production API return value + the flag) because a setup that silently no-opped
    /// would make the second half pass for no reason at all.
    ///
    /// R1 and `a_dead_player_pin_is_illegal` are the two behaviour changes of one
    /// conjunct pair, deliberately kept as separate rows: elimination was already enforced
    /// here, phasing was not.
    ///
    /// REVERT-PROBE: drop the `is_phased_out` conjunct in `player_exists_for_choice` ⇒ the
    /// phased-out half resolves ⇒ FAILS (and `a_dead_player_pin_is_illegal` does not move,
    /// which is what attributes this row to the phasing conjunct specifically).
    #[test]
    fn a_phased_out_player_pin_is_illegal() {
        let pin_slot = DecisionSlot {
            source: this_obj(71, Some(0)),
            point: ChoicePoint::AnnouncedTarget,
            index: 0,
        };
        let template = DecisionTemplate {
            owner: PlayerId(0),
            decisions: vec![PinnedDecision::Targets {
                slot: pin_slot.clone(),
                targets: vec![TargetPin::Player(PlayerId(1))],
            }],
            replay: ReplayMode::Scheduled {
                count: IterationCount::Fixed(1),
            },
            key: tri_key(),
        };

        // PHASED-IN half — the positive reach-guard.
        let phased_in = GameState::new_two_player(7);
        assert!(
            !phased_in.players[1].is_phased_out(),
            "fixture: P1 starts phased in"
        );
        assert_eq!(
            resolve(&template, 0, &phased_in).unwrap(),
            vec![ConcreteDecision::Targets {
                slot: pin_slot.clone(),
                targets: vec![ConcreteTarget::Player(PlayerId(1))],
            }],
            "a phased-in player pin resolves unchanged"
        );

        // PHASED-OUT half — the same board, transitioned through the PRODUCTION API.
        let mut phased_out = phased_in.clone();
        let mut events = Vec::new();
        let transitioned =
            crate::game::phasing::phase_out_player(&mut phased_out, PlayerId(1), &mut events);
        assert_eq!(
            transitioned,
            vec![PlayerId(1)],
            "setup anti-vacuity: phase_out_player must report the seat it transitioned"
        );
        assert!(
            phased_out.players[1].is_phased_out(),
            "setup anti-vacuity: P1 must read as phased out"
        );
        assert!(
            !phased_out.players[1].is_eliminated,
            "the ONLY variable is phasing — P1 must still be un-eliminated, or this row \
             would be a second copy of `a_dead_player_pin_is_illegal`"
        );

        assert_eq!(
            resolve(&template, 0, &phased_out).unwrap_err(),
            ReplayFailure::IllegalTarget {
                slot: pin_slot,
                pin: TargetPin::Player(PlayerId(1)),
            },
            "CR 702.26b MIRROR: a phased-out seat is treated as though it does not exist, \
             so it is not choosable here either"
        );
    }

    /// R2 — CR 115.10a is a BOUNDARY, and this row is what stops a future "fix" from
    /// erasing it: a targeting-only exclusion gates the TARGET seam and must NOT gate the
    /// CHOICE seam.
    ///
    /// One board, one SHROUDED seat (CR 702.18a — shroud blocks every source, including
    /// the shrouded player's own, so the assertion does not depend on who the source
    /// controller is), and two assertions at two different seams:
    ///
    /// 1. the EXCLUDE half — `targeting::find_legal_targets` drops the seat. This is the
    ///    paired POSITIVE: it proves the shroud grant actually took effect, so assertion 2
    ///    is about the seam boundary and not about a setup that silently did nothing.
    /// 2. the ADMIT half — `resolve_target`'s `TargetPin::Player` arm still resolves it,
    ///    because a proliferate choice (CR 701.34a) is not a target and refusing it here
    ///    is the over-veto class this phase exists to remove.
    ///
    /// REVERT-PROBE: route the `TargetPin::Player` arm through
    /// `targeting::player_is_legal_target` instead of `players::player_exists_for_choice`
    /// ⇒ assertion 2 FAILS while assertion 1 still passes.
    #[test]
    fn a_shrouded_seat_is_untargetable_yet_still_choosable_at_the_pin_recheck() {
        use crate::types::ability::{
            ControllerRef, StaticDefinition, TargetFilter, TargetRef, TypedFilter,
        };
        use crate::types::statics::StaticMode;

        let mut state = GameState::new_two_player(42);

        // P1 gains shroud from a permanent they control ("You have shroud"). Built with
        // the production `zones::create_object`, not a raw `objects.insert`: a raw insert
        // never joins `state.battlefield`, so `game_functioning_statics` would not see the
        // grantor and the shroud would silently never apply.
        let grantor = crate::game::zones::create_object(
            &mut state,
            CardId(90),
            PlayerId(1),
            "You Have Shroud Source".to_string(),
            Zone::Battlefield,
        );
        state.objects.get_mut(&grantor).unwrap().static_definitions =
            vec![
                StaticDefinition::new(StaticMode::Shroud).affected(TargetFilter::Typed(
                    TypedFilter::default().controller(ControllerRef::You),
                )),
            ]
            .into();
        crate::game::layers::flush_layers(&mut state);

        // 1. EXCLUDE half, and the setup's positive control: the TARGET seam drops P1.
        let source = crate::game::zones::create_object(
            &mut state,
            CardId(91),
            PlayerId(0),
            "Targeting Spell".to_string(),
            Zone::Battlefield,
        );
        let targets = crate::game::targeting::find_legal_targets(
            &state,
            &TargetFilter::Any,
            PlayerId(0),
            source,
        );
        assert!(
            !targets.contains(&TargetRef::Player(PlayerId(1))),
            "CR 702.18a: the shroud grant must actually bite at the TARGET seam — if it \
             does not, assertion 2 below proves nothing. Got {targets:?}"
        );
        assert!(
            targets.contains(&TargetRef::Player(PlayerId(0))),
            "the un-shrouded seat is still targetable, so the exclusion above is shroud \
             and not an empty legal set"
        );

        // 2. ADMIT half: the CHOICE seam still resolves the same seat.
        let pin_slot = DecisionSlot {
            source: this_obj(92, None),
            point: ChoicePoint::AnnouncedTarget,
            index: 0,
        };
        let template = DecisionTemplate {
            owner: PlayerId(0),
            decisions: vec![PinnedDecision::Targets {
                slot: pin_slot.clone(),
                targets: vec![TargetPin::Player(PlayerId(1))],
            }],
            replay: ReplayMode::Scheduled {
                count: IterationCount::Fixed(1),
            },
            key: tri_key(),
        };
        assert_eq!(
            resolve(&template, 0, &state).unwrap(),
            vec![ConcreteDecision::Targets {
                slot: pin_slot,
                targets: vec![ConcreteTarget::Player(PlayerId(1))],
            }],
            "CR 115.10a: a CHOSEN seat is not a TARGETED seat — the targeting-only \
             exclusions must not reach this seam"
        );
    }

    /// T5b (G2 sibling): an `Order` pin whose recorded source is GONE does not fail at all,
    /// and does not take the rest of the template down with it.
    ///
    /// CR 400.7: the object that asked is replaced between repetitions, so an ordering pin's
    /// source is provenance and a dead one is not an error. `resolve` is a per-pin `Result`
    /// collect, so the pair matters: the live `Targets` pin beside it still resolves, which a
    /// re-binding `Order` arm would have discarded before any consumer saw it. Together
    /// T5+T5b prove failure selection is per pin kind — a `Targets` pin still fails closed
    /// (CR 608.2b) on the very same board.
    #[test]
    fn static_order_pin_with_a_dead_source_resolves_and_spares_the_template_400_7() {
        let dead = this_obj(40, Some(2));
        let live = this_obj(41, Some(1));
        let template = |decisions: Vec<PinnedDecision>| DecisionTemplate {
            owner: PlayerId(0),
            decisions,
            replay: ReplayMode::Static,
            key: tri_key(),
        };
        let order_pin = PinnedDecision::Order {
            slot: DecisionSlot::first(dead.clone(), ChoicePoint::TriggerOrder),
            pos: 0,
        };
        let targets_pin = PinnedDecision::Targets {
            slot: DecisionSlot {
                source: live.clone(),
                point: ChoicePoint::AnnouncedTarget,
                index: 0,
            },
            targets: vec![TargetPin::ByIdentity(live)],
        };

        let mut state = GameState::new_two_player(7);
        bf_object(&mut state, 41, 41, 1);
        assert!(
            !state.objects.contains_key(&ObjectId(40)),
            "reach-guard: the Order pin's recorded source really is absent from this board"
        );

        let out = resolve(
            &template(vec![order_pin.clone(), targets_pin.clone()]),
            0,
            &state,
        )
        .expect("a dead Order source is provenance, not a failure");
        assert_eq!(
            out.len(),
            2,
            "both pins are carried: the dead Order source discards nobody's answer"
        );
        assert!(
            matches!(out[1], ConcreteDecision::Targets { .. }),
            "the live Targets pin beside it still resolved"
        );

        // The sibling half: a `Targets` pin still fails closed on the same board.
        let mut absent = GameState::new_two_player(7);
        bf_object(&mut absent, 40, 40, 2);
        assert!(
            matches!(
                resolve(&template(vec![order_pin, targets_pin]), 0, &absent).unwrap_err(),
                ReplayFailure::IllegalTarget { .. }
            ),
            "failure selection is per pin kind: a Targets pin whose target left still fails"
        );
    }

    /// T6 (CR 400.7, multi-authority): a re-entered permanent (same `ObjectId`,
    /// `incarnation` bumped) no longer matches a pin latched to the prior incarnation ⇒
    /// `resolve_source` `None`. Control: the matching incarnation resolves. An id-only
    /// matcher would wrongly resolve the stale pin.
    #[test]
    fn reentry_incarnation_invalidates_thisobject() {
        let mut state = GameState::new_two_player(7);
        bf_object(&mut state, 50, 50, 5); // current incarnation is 5

        assert_eq!(
            resolve_source(&this_obj(50, Some(4)), &state),
            None,
            "a bumped incarnation (5 ≠ latched 4) must NOT match (CR 400.7)"
        );
        assert_eq!(
            resolve_source(&this_obj(50, Some(5)), &state),
            Some(ObjectId(50)),
            "the matching incarnation resolves — the matcher reads incarnation, not just id"
        );
    }

    /// T7 (multi-authority): two battlefield objects share a `card_id`; `AllCopies`
    /// resolves to the LOWEST `ObjectId`, stably. Adding a lower-id same-card object
    /// moves the result to it — proving deterministic-lowest, not `im::HashMap` order.
    #[test]
    fn allcopies_resolves_deterministically() {
        let mut state = GameState::new_two_player(7);
        bf_object(&mut state, 60, 100, 0);
        bf_object(&mut state, 65, 100, 0);
        assert_eq!(resolve_source(&all_copies(100), &state), Some(ObjectId(60)));
        assert_eq!(
            resolve_source(&all_copies(100), &state),
            Some(ObjectId(60)),
            "stable across calls"
        );

        bf_object(&mut state, 55, 100, 0); // a lower-id copy
        assert_eq!(
            resolve_source(&all_copies(100), &state),
            Some(ObjectId(55)),
            "resolves to the new lowest id — deterministic-lowest, not hash order"
        );
    }

    /// T8 (CR 732.2a): the predictability gate rejects a required slot with no matching
    /// pin (`UnpinnedChoice`); a fully-pinned template over the same required slots
    /// passes. A gate that didn't diff required-vs-pinned would fail the negative half.
    #[test]
    fn gate_rejects_unpinned_choice() {
        let slot_a = DecisionSlot {
            source: this_obj(70, None),
            point: ChoicePoint::MayGate,
            index: 0,
        };
        let slot_b = DecisionSlot {
            source: this_obj(71, None),
            point: ChoicePoint::AnnouncedTarget,
            index: 0,
        };
        let required = vec![
            DecisionPoint {
                slot: slot_a.clone(),
                kind: DecisionPointKind::MayChoice,
            },
            DecisionPoint {
                slot: slot_b.clone(),
                kind: DecisionPointKind::Targets {
                    legal_targets: vec![],
                    min_targets: 0,
                    max_targets: 0,
                    ordered: false,
                },
            },
        ];

        // Pins only slot_a ⇒ slot_b is unpinned.
        let partial = DecisionTemplate {
            owner: PlayerId(0),
            decisions: vec![PinnedDecision::MayChoice {
                slot: slot_a.clone(),
                take: MayChoiceOption::Take,
            }],
            replay: ReplayMode::Static,
            key: tri_key(),
        };
        assert_eq!(
            predictability_gate(&partial, &required).unwrap_err(),
            PredictabilityViolation::UnpinnedChoice {
                slot: slot_b.clone()
            },
            "the specific unpinned slot is reported"
        );

        // POSITIVE PAIR: pin both ⇒ Ok.
        let full = DecisionTemplate {
            owner: PlayerId(0),
            decisions: vec![
                PinnedDecision::MayChoice {
                    slot: slot_a,
                    take: MayChoiceOption::Take,
                },
                PinnedDecision::Targets {
                    slot: slot_b,
                    targets: vec![],
                },
            ],
            replay: ReplayMode::Static,
            key: tri_key(),
        };
        assert!(
            predictability_gate(&full, &required).is_ok(),
            "a fully-pinned template passes the gate"
        );
    }

    /// T8b (CR 732.2a): COVERAGE is KIND-AWARE. A pin at a published point's slot whose CR
    /// choice kind is not that point's answers a different question, and an ordering pin
    /// (CR 603.3b) answers no loop-declaration point at all — both leave the point unpinned.
    ///
    /// Asserted on `predictability_gate` DIRECTLY, so no leg can be satisfied by
    /// `validate_pins` instead.
    #[test]
    fn gate_coverage_is_kind_aware() {
        let slot = DecisionSlot::first(this_obj(80, None), ChoicePoint::AnnouncedTarget);
        let required = vec![DecisionPoint {
            slot: slot.clone(),
            kind: DecisionPointKind::Targets {
                legal_targets: vec![],
                min_targets: 1,
                max_targets: 1,
                ordered: false,
            },
        }];
        let template = |decisions| DecisionTemplate {
            owner: PlayerId(0),
            decisions,
            replay: ReplayMode::Static,
            key: tri_key(),
        };

        // PAIRED POSITIVE on the same point and the same call.
        assert!(
            predictability_gate(
                &template(vec![PinnedDecision::Targets {
                    slot: slot.clone(),
                    targets: vec![],
                }]),
                &required
            )
            .is_ok(),
            "the point's own kind at the point's own slot is its answer"
        );

        // CR 603.5 vs CR 601.2c: another choice kind at the SAME slot.
        assert_eq!(
            predictability_gate(
                &template(vec![PinnedDecision::MayChoice {
                    slot: slot.clone(),
                    take: MayChoiceOption::Take,
                }]),
                &required
            )
            .unwrap_err(),
            PredictabilityViolation::UnpinnedChoice { slot: slot.clone() },
            "a `may` answer names no target, so the published targeting point stays unpinned"
        );

        // CR 603.3b: an ordering pin on the point's own SOURCE — the shape that used to cover
        // it, because `pin_slot` synthesized `{source, index 0}` for it.
        assert_eq!(
            predictability_gate(
                &template(vec![PinnedDecision::Order {
                    slot: DecisionSlot::first(slot.source.clone(), ChoicePoint::TriggerOrder),
                    pos: 0,
                }]),
                &required
            )
            .unwrap_err(),
            PredictabilityViolation::UnpinnedChoice { slot },
            "an ordering pin addresses no loop-declaration slot, so it covers nothing"
        );
    }

    /// T9 (G3, compile-enforced): this exhaustive, wildcard-free `match` mirrors
    /// `TargetSchedule::ranking_at`'s. Adding an outcome-carrying `TargetSchedule` variant fails
    /// to compile in BOTH, forcing re-review of the CR 732.2a predictability firewall.
    #[test]
    fn target_schedule_predictability_firewall_is_exhaustive() {
        let variants = [
            TargetSchedule::Constant(obj_rank(this_obj(1, None))),
            TargetSchedule::RoundRobin(vec![obj_rank(this_obj(1, None))]),
            TargetSchedule::Piecewise(vec![(0, obj_rank(this_obj(1, None)))]),
        ];
        for sched in &variants {
            // NO wildcard arm: each variant is a pure fn of (iteration index, live set),
            // carrying no prior-outcome input.
            let is_pure = match sched {
                TargetSchedule::Constant(_) => true,
                TargetSchedule::RoundRobin(_) => true,
                TargetSchedule::Piecewise(_) => true,
            };
            assert!(is_pure);
        }
    }

    /// Insert an untapped GREEN 1/1 creature controlled by P0 on the battlefield.
    fn green_creature(state: &mut GameState, id: u64) {
        use crate::types::card_type::CoreType;
        let oid = ObjectId(id);
        let mut o = GameObject::new(
            oid,
            CardId(id),
            PlayerId(0),
            "Saproling".to_string(),
            Zone::Battlefield,
        );
        o.card_types.core_types = vec![CoreType::Creature];
        o.color = vec![crate::types::mana::ManaColor::Green];
        state.objects.insert(oid, o);
        state.battlefield.push_back(oid);
    }

    /// Convoke-pin unit (§11): `resolve_pin(ConvokeTaps)` at a live `ManaPayment{Convoke}`
    /// delegates to the single-authority `select_convoke_taps`, pulling the locked cost from
    /// `pending_cast` and the payer from the prompt. Positive: a `{G}` pending cost + two
    /// green creatures ⇒ `ConcreteDecision::ConvokeTaps` with the minimal set (both nontoken,
    /// so `DetectionFodderFirst`'s tie-break collapses to lowest-id here).
    /// Negative (revert-failing wiring): away from a `ManaPayment` prompt (no `pending_cast`)
    /// ⇒ `Err(UnpayableConvoke)` — proves the pin never fabricates taps without a live cost.
    #[test]
    fn convoke_pin_resolves_minimal_set_and_fails_closed() {
        use crate::types::game_state::{ConvokeMode, PendingCast};
        use crate::types::mana::{ManaCost, ManaCostShard, ManaType};

        let slot = DecisionSlot {
            source: this_obj(99, None),
            point: ChoicePoint::ConvokeTaps,
            index: 0,
        };
        let pin = PinnedDecision::ConvokeTaps { slot: slot.clone() };

        // Positive: at a live ManaPayment{Convoke} with a {G} locked cost + two green creatures.
        let mut state = GameState::new_two_player(7);
        green_creature(&mut state, 40);
        green_creature(&mut state, 41);
        let ability = crate::types::ability::ResolvedAbility::new(
            crate::types::ability::Effect::unimplemented("test", "convoke pin fixture"),
            Vec::new(),
            ObjectId(40),
            PlayerId(0),
        );
        let pending = PendingCast::new(
            ObjectId(50),
            CardId(50),
            ability,
            ManaCost::Cost {
                shards: vec![ManaCostShard::Green],
                generic: 0,
            },
        );
        state.pending_cast = Some(Box::new(pending));
        state.waiting_for = WaitingFor::ManaPayment {
            player: PlayerId(0),
            convoke_mode: Some(ConvokeMode::Convoke),
        };

        let out = resolve_pin(&pin, 0, &state).expect("convoke pin resolves to a tap set");
        match out {
            ConcreteDecision::ConvokeTaps { creatures, .. } => {
                assert_eq!(
                    creatures,
                    vec![(ObjectId(40), ManaType::Green)],
                    "{{G}} ⇒ exactly one tap, lowest-id green (CR 702.51b), delegated to select_convoke_taps"
                );
            }
            other => panic!("expected ConvokeTaps, got {other:?}"),
        }

        // Negative (fail-closed wiring): default two-player state is at Priority with no
        // pending_cast ⇒ the pin cannot read a live cost ⇒ UnpayableConvoke.
        let idle = GameState::new_two_player(7);
        assert!(
            matches!(
                resolve_pin(&pin, 0, &idle),
                Err(ReplayFailure::UnpayableConvoke { .. })
            ),
            "no live ManaPayment/pending_cast ⇒ UnpayableConvoke (never fabricate taps)"
        );
    }

    // ── item-4 R1 — the parameterized announcement subject (`Ranking`) ──

    /// Insert an object into an arbitrary zone. `bf_object` above is battlefield-only, and
    /// rows R1-h/i need the CR 114.4 command zone and the graveyard.
    fn zoned_object(state: &mut GameState, id: u64, zone: Zone) -> ObjectId {
        let oid = ObjectId(id);
        let mut o = GameObject::new(
            oid,
            CardId(id),
            PlayerId(0),
            "Ability Source".to_string(),
            zone,
        );
        o.incarnation = 3;
        state.objects.insert(oid, o);
        oid
    }

    /// CR 702.11c: give `player` hexproof through the transient-grant path
    /// `static_abilities::player_has_hexproof` already reads
    /// (`transient_grants_static_mode_to_player`). No layer pass is needed — that reader
    /// scans `transient_continuous_effects` directly.
    fn grant_player_hexproof(state: &mut GameState, player: PlayerId) {
        use crate::types::ability::{ContinuousModification, Duration, TargetFilter};
        use crate::types::statics::StaticMode;
        state.add_transient_continuous_effect(
            ObjectId(9001),
            player,
            Duration::UntilEndOfTurn,
            TargetFilter::SpecificPlayer { id: player },
            vec![ContinuousModification::AddStaticMode {
                mode: StaticMode::Hexproof,
            }],
            None,
        );
    }

    /// One `Targets` pin carrying one `Scheduled` pin, slotted on `slot_source`.
    fn ranked_template(slot_source: DecisionSource, sched: TargetSchedule) -> DecisionTemplate {
        DecisionTemplate {
            owner: PlayerId(0),
            decisions: vec![PinnedDecision::Targets {
                slot: DecisionSlot {
                    source: slot_source,
                    point: ChoicePoint::AnnouncedTarget,
                    index: 0,
                },
                targets: vec![TargetPin::Scheduled(sched)],
            }],
            replay: ReplayMode::Scheduled {
                count: IterationCount::Fixed(1),
            },
            key: tri_key(),
        }
    }

    fn sole_target(out: &[ConcreteDecision]) -> ConcreteTarget {
        match &out[0] {
            ConcreteDecision::Targets { targets, .. } => targets[0],
            other => panic!("expected Targets, got {other:?}"),
        }
    }

    /// **Row R1-a — the maintained-invariant equality row.** A one-element
    /// `Constant(Ranking::one(Object(src)))` is behaviour-identical to the pre-parameterization
    /// `Constant(src)`, and the HEAD is what every variant resolves.
    ///
    /// # Non-vacuity / discrimination
    ///
    /// The one-element half alone is satisfied by ANY entry-selection rule — first, last,
    /// random — because on a one-element list they coincide. The paired reach-guard is
    /// therefore a TWO-entry ranking whose head and tail are BOTH legal live objects: only a
    /// head-selecting reader answers the head there.
    ///
    /// REVERT-PROBE: make `Ranking::head` return the LAST entry (`self.0.last().unwrap()`) ⇒
    /// every two-entry assertion below flips to ObjectId(21) ⇒ FAILS, on all three
    /// `TargetSchedule` variants. The one-element assertions stay green under that mutation,
    /// which is exactly why they are not the discriminator.
    #[test]
    fn r1a_a_one_element_ranking_is_the_old_constant_and_every_variant_resolves_its_head() {
        let mut state = GameState::new_two_player(7);
        bf_object(&mut state, 20, 20, 0);
        bf_object(&mut state, 21, 21, 0);
        let (a, b) = (this_obj(20, None), this_obj(21, None));
        let slot_src = this_obj(99, None);

        // ── the equality half: one element behaves as the old constant subject ──
        let one = ranked_template(
            slot_src.clone(),
            TargetSchedule::Constant(obj_rank(a.clone())),
        );
        assert_eq!(
            sole_target(&resolve(&one, 0, &state).expect("a live battlefield head resolves")),
            ConcreteTarget::Object(ObjectId(20)),
            "a one-element ranking resolves exactly what `Constant(src)` resolved"
        );

        // ── the reach-guard: BOTH entries live, so only head-selection answers 20 ──
        let two = Ranking::new(vec![
            AnnouncementSubject::Object(a.clone()),
            AnnouncementSubject::Object(b.clone()),
        ])
        .expect("two distinct subjects are a legal ranking");
        for (label, sched) in [
            ("Constant", TargetSchedule::Constant(two.clone())),
            ("RoundRobin", TargetSchedule::RoundRobin(vec![two.clone()])),
            (
                "Piecewise",
                TargetSchedule::Piecewise(vec![(0, two.clone())]),
            ),
        ] {
            let template = ranked_template(slot_src.clone(), sched);
            let out = resolve(&template, 0, &state).expect("the head is a live object");
            assert_eq!(
                sole_target(&out),
                ConcreteTarget::Object(ObjectId(20)),
                "{label}: with BOTH entries legal, the step resolves its ranking's HEAD — a \
                 last-entry (or any-entry) reader answers 21 here"
            );
        }

        // Attribution control: the tail IS reachable as a head, so 21 is not simply
        // unresolvable on this board.
        let tail_first = ranked_template(slot_src, TargetSchedule::Constant(obj_rank(b)));
        assert_eq!(
            sole_target(&resolve(&tail_first, 0, &state).expect("21 is live too")),
            ConcreteTarget::Object(ObjectId(21)),
            "the tail entry resolves fine when it IS the head — the row measures POSITION, not \
             a dead object"
        );
    }

    /// **Row R1-b — the head-only discriminator (CR 732.2a).** An illegal head is
    /// `IllegalTarget` even when a later entry is perfectly legal. Skipping to that later
    /// entry would be the conditional action CR 732.2a bars ("the outcome of a game event
    /// determines the next action a player takes"). Nothing advances a ranking, which is why
    /// `schedule_announces_every_declared_subject` refuses a longer one at declare time.
    ///
    /// Both subject arms are exercised, because they fail through DIFFERENT predicates:
    /// `Object` through `resolve_source`'s `None`, `Seat` through `player_is_legal_target`'s
    /// `false` (CR 702.11c hexproof — an existence-only check would let it through).
    ///
    /// # Non-vacuity / discrimination
    ///
    /// An `IllegalTarget` is also what a wholly broken resolver returns, so each arm pairs
    /// with the SAME ranking reordered to put the legal entry first, which must RESOLVE.
    ///
    /// REVERT-PROBE: implement first-legal-wins in `evaluate_schedule`
    /// (`ranking.iter().find_map(..)` instead of `head()`) ⇒ both refusals below resolve to
    /// the second entry ⇒ FAILS twice, while both positives stay green.
    #[test]
    fn r1b_an_illegal_head_refuses_even_when_a_later_entry_is_legal() {
        let mut state = GameState::new_two_player(7);
        bf_object(&mut state, 20, 20, 0); // the live object
        let live_src = this_obj(20, None);
        let absent_src = this_obj(u64::MAX, None); // never inserted ⇒ resolve_source None
        let slot_src = this_obj(20, None); // a live battlefield ability instance

        // ── the OBJECT arm ──
        let head_dead = Ranking::new(vec![
            AnnouncementSubject::Object(absent_src.clone()),
            AnnouncementSubject::Object(live_src.clone()),
        ])
        .expect("legal ranking");
        assert!(
            matches!(
                resolve(
                    &ranked_template(slot_src.clone(), TargetSchedule::Constant(head_dead)),
                    0,
                    &state
                ),
                Err(ReplayFailure::IllegalTarget { .. })
            ),
            "CR 732.2a: a dead HEAD refuses — it must NOT skip to the live tail"
        );
        let head_live = Ranking::new(vec![
            AnnouncementSubject::Object(live_src),
            AnnouncementSubject::Object(absent_src.clone()),
        ])
        .expect("legal ranking");
        assert_eq!(
            sole_target(
                &resolve(
                    &ranked_template(slot_src.clone(), TargetSchedule::Constant(head_live)),
                    0,
                    &state
                )
                .expect("the SAME two subjects, legal one first, resolve")
            ),
            ConcreteTarget::Object(ObjectId(20)),
            "paired positive: the identical pair with the LIVE entry first resolves — the \
             refusal above is caused by POSITION, not by the resolver being broken"
        );

        // ── the SEAT arm: hexproof, so the head is illegal as a TARGET while existing ──
        grant_player_hexproof(&mut state, PlayerId(1));
        let head_hexproofed = Ranking::new(vec![
            AnnouncementSubject::Seat(PlayerId(1)),
            AnnouncementSubject::Seat(PlayerId(0)),
        ])
        .expect("legal ranking");
        assert!(
            matches!(
                resolve(
                    &ranked_template(slot_src.clone(), TargetSchedule::Constant(head_hexproofed)),
                    0,
                    &state
                ),
                Err(ReplayFailure::IllegalTarget { .. })
            ),
            "CR 702.11c: a hexproofed HEAD refuses — and it EXISTS, so an existence-only \
             authority (`player_exists_for_choice`) would have resolved it"
        );
        let head_legal_seat = Ranking::new(vec![
            AnnouncementSubject::Seat(PlayerId(0)),
            AnnouncementSubject::Seat(PlayerId(1)),
        ])
        .expect("legal ranking");
        assert_eq!(
            sole_target(
                &resolve(
                    &ranked_template(slot_src, TargetSchedule::Constant(head_legal_seat)),
                    0,
                    &state
                )
                .expect("the SAME two seats, legal one first, resolve")
            ),
            ConcreteTarget::Player(PlayerId(0)),
            "paired positive: seats DO resolve on this board (the source's own controller is \
             not an opponent, so CR 702.11c does not bite) — so the refusal above is the \
             hexproof, not a seat arm that never resolves"
        );
    }

    /// **Row R1-d — multi-authority.** Two ranked slots on ONE source are resolved
    /// INDEPENDENTLY; neither inherits the other's answer.
    ///
    /// # Non-vacuity / discrimination
    ///
    /// Arm A gives the two slots DIFFERENT legal seats, so a resolver that answered once and
    /// reused the answer produces two identical targets and fails the vector comparison. Arm B
    /// makes slot 1's seat hexproofed while slot 0's stays legal: the whole-template resolve
    /// must fail NAMING SLOT 1, and slot 0 alone must still resolve — a copied answer would
    /// have made slot 1 succeed.
    ///
    /// REVERT-PROBE: resolve once and reuse across slots ⇒ arm A's two answers agree ⇒ FAILS,
    /// and arm B stops refusing ⇒ FAILS.
    #[test]
    fn r1d_two_ranked_slots_on_one_source_do_not_inherit_each_others_answer() {
        // A 3-seat board so slot 0 and slot 1 name two DIFFERENT seats, neither of them the
        // source's own controller — the shape the plan's fixture specifies.
        let mut state = crate::game::scenario::GameScenario::new_n_player(3, 7)
            .build()
            .state()
            .clone();
        bf_object(&mut state, 20, 20, 0);
        let src = this_obj(20, None);
        // The parameter names the INSTANCE, not the choice: every caller pairs the slot with a
        // `Targets` pin announcing a different seat on the one source, so the point is fixed
        // here and the number is which instance of it.
        let slot_at = |index: u8| DecisionSlot {
            source: src.clone(),
            point: ChoicePoint::AnnouncedTarget,
            index,
        };
        let pin_at = |index: u8, seat: PlayerId| PinnedDecision::Targets {
            slot: slot_at(index),
            targets: vec![TargetPin::Scheduled(TargetSchedule::Constant(seat_rank(
                seat,
            )))],
        };
        let template_of = |pins: Vec<PinnedDecision>| DecisionTemplate {
            owner: PlayerId(0),
            decisions: pins,
            replay: ReplayMode::Scheduled {
                count: IterationCount::Fixed(1),
            },
            key: tri_key(),
        };

        // ── arm A: two DIFFERENT legal seats ⇒ two DIFFERENT answers ──
        let both = template_of(vec![pin_at(0, PlayerId(1)), pin_at(1, PlayerId(2))]);
        let out = resolve(&both, 0, &state).expect("both seats are legal targets here");
        let answers: Vec<ConcreteTarget> = out
            .iter()
            .map(|d| match d {
                ConcreteDecision::Targets { targets, .. } => targets[0],
                other => panic!("expected Targets, got {other:?}"),
            })
            .collect();
        assert_eq!(
            answers,
            vec![
                ConcreteTarget::Player(PlayerId(1)),
                ConcreteTarget::Player(PlayerId(2))
            ],
            "each slot resolves its OWN ranking's head — a resolve-once-and-reuse \
             implementation answers PlayerId(1) twice"
        );

        // ── arm B: slot 1's seat is hexproofed; slot 0's stays legal ──
        grant_player_hexproof(&mut state, PlayerId(2));
        let err = resolve(&both, 0, &state)
            .expect_err("slot 1's seat is now an illegal TARGET (CR 702.11c)");
        match err {
            ReplayFailure::IllegalTarget { slot, .. } => assert_eq!(
                slot,
                slot_at(1),
                "the failure names SLOT 1 — slot 0's success was not copied onto it"
            ),
            other => panic!("expected IllegalTarget, got {other:?}"),
        }
        // Paired positives: each slot ALONE answers the way the combined run says it does.
        assert_eq!(
            sole_target(
                &resolve(&template_of(vec![pin_at(0, PlayerId(1))]), 0, &state)
                    .expect("slot 0 alone still resolves")
            ),
            ConcreteTarget::Player(PlayerId(1)),
            "slot 0 is unaffected by slot 1's refusal"
        );
        assert!(
            matches!(
                resolve(&template_of(vec![pin_at(1, PlayerId(2))]), 0, &state),
                Err(ReplayFailure::IllegalTarget { .. })
            ),
            "slot 1 alone refuses — so the combined refusal is slot 1's own verdict"
        );
    }

    /// **Row R1-f — the LOAD-seam invariant.** A wire-supplied empty or duplicated ranking
    /// fails deserialization, which is what makes [`Ranking::head`] infallible: no `Option`
    /// and no panic path leak into the resolver. Same class as the wire-sourced
    /// `deliverable_capacity` defect `reject_zero_bound_shortcut_offer` closes.
    ///
    /// # Non-vacuity / discrimination
    ///
    /// The paired positive is a VALID two-entry ranking round-tripping equal — without it a
    /// `Deserialize` impl that rejected everything would satisfy both negatives.
    ///
    /// REVERT-PROBE: drop `#[serde(try_from = "Vec<AnnouncementSubject>")]` from `Ranking` ⇒
    /// `[]` deserializes into `Ranking(vec![])` ⇒ this row's `is_err()` FAILS (and `head()`
    /// on that value would panic in production rather than refuse).
    #[test]
    fn r1f_an_empty_or_duplicated_ranking_fails_the_load() {
        let seat = |p: u8| AnnouncementSubject::Seat(PlayerId(p));

        assert!(
            serde_json::from_str::<Ranking>("[]").is_err(),
            "an empty ranking names nobody — it must not survive the load seam"
        );

        let duplicated =
            serde_json::to_string(&vec![seat(1), seat(1)]).expect("the raw list serializes");
        assert!(
            serde_json::from_str::<Ranking>(&duplicated).is_err(),
            "CR 601.2c: a repeated subject is the same declaration twice, not an ordering"
        );

        // Paired positive: a legal ranking round-trips equal, so the refusals above are the
        // invariant and not a broken codec.
        let valid = Ranking::new(vec![seat(1), seat(0)]).expect("distinct subjects");
        let json = serde_json::to_string(&valid).expect("serialize");
        assert_eq!(
            serde_json::from_str::<Ranking>(&json).expect("a legal ranking round-trips"),
            valid,
            "the newtype serializes as its inner list and reloads through the checked TryFrom"
        );
        assert_eq!(
            json, r#"[{"Seat":1},{"Seat":0}]"#,
            "and the wire shape IS the bare list — the `try_from` shim adds no envelope"
        );

        // The constructor's own two clauses, named (the `TryFrom` above delegates here).
        assert_eq!(Ranking::new(vec![]).unwrap_err(), RankingError::Empty);
        assert_eq!(
            Ranking::new(vec![seat(1), seat(1)]).unwrap_err(),
            RankingError::DuplicateSubject
        );
    }

    /// **Rows R1-g / R1-h / R1-i — the `Seat` arm's SOURCE, one instrument, three zones.**
    ///
    /// A ranked `Seat` is a TARGET (CR 601.2c), so `player_is_legal_target` needs the ABILITY
    /// INSTANCE that would name it (CR 702.11c is source-controller-relative; CR 702.16b reads
    /// the source's characteristics). That is `resolve_ability_instance`, NOT `resolve_source`:
    ///
    /// * **R1-g, battlefield** — resolves. The control arm; the only one of the three that can
    ///   fail for a boring reason (a dead harness).
    /// * **R1-h, command zone** — resolves. CR 114.2 puts an emblem — "both owned and
    ///   controlled by that player" — there, and CR 114.4 is why its abilities function from
    ///   there (CR 113.6p for the plane / scheme / conspiracy members of the same class).
    ///   `crates/engine/tests/fixtures/dellian_emblem_conqueror_4p.json.gz` is a real board
    ///   whose published `Targets` point names exactly such a source.
    /// * **R1-i, graveyard** — refuses. With no live ability instance the engine cannot certify
    ///   that the object it would ask the CR 702.11c question about still IS that instance
    ///   (CR 400.7 / CR 608.2b). The seat still EXISTS and a graveyard object still carries a
    ///   `controller`, so the question is answerable — what is missing is the certification,
    ///   and CR 732.1 + CR 732.2a make refusing free — "may suggest" is a permission, not an
    ///   obligation (no declaration ⇒ the table plays it out manually).
    ///
    /// # Non-vacuity / discrimination
    ///
    /// R1-g and R1-i must come out the OTHER way on the SAME instrument in the same run: one
    /// resolving and one refusing is what proves the harness reports both values. R1-h is the
    /// row that discriminates this specification from plain fail-closed-on-`resolve_source`.
    ///
    /// REVERT-PROBES: (a) derive the arm from `resolve_source` alone ⇒ the command-zone case
    /// resolves `None` ⇒ **R1-h FAILS**; (b) break the battlefield disjunct ⇒ R1-g FAILS;
    /// (c) fall back to `player_exists_for_choice` when the accessor is `None` ⇒ the graveyard
    /// seat resolves ⇒ **R1-i FAILS**.
    ///
    /// These three SAMPLE the zone space; they do not enumerate it. Exile, a stale CR 400.7
    /// incarnation and a different object are pinned on one board by the shipped row
    /// `game::engine::command_zone_sourced_slot_matches_and_graveyard_still_aborts` (row R1-l),
    /// whose subject `slot_source_prompted` now delegates to `resolve_ability_instance` — so
    /// that coverage transfers to this accessor rather than being skipped.
    #[test]
    fn r1ghi_a_ranked_seat_resolves_from_battlefield_and_command_but_fails_closed_elsewhere() {
        let mut state = GameState::new_two_player(7);
        let battlefield = zoned_object(&mut state, 900, Zone::Battlefield);
        let emblem = zoned_object(&mut state, 901, Zone::Command);
        let graveyard = zoned_object(&mut state, 902, Zone::Graveyard);

        let seat = PlayerId(1);
        let resolve_from = |src: DecisionSource, state: &GameState| {
            resolve(
                &ranked_template(src, TargetSchedule::Constant(seat_rank(seat))),
                0,
                state,
            )
        };

        // R1-g: battlefield ⇒ resolves.
        assert_eq!(
            sole_target(
                &resolve_from(this_obj(battlefield.0, Some(3)), &state)
                    .expect("a live battlefield ability instance certifies the seat")
            ),
            ConcreteTarget::Player(seat),
            "R1-g: the control arm resolves — the instrument can return a target"
        );

        // R1-h: CR 114.4 / CR 113.6p command zone ⇒ resolves.
        assert_eq!(
            sole_target(
                &resolve_from(this_obj(emblem.0, Some(3)), &state)
                    .expect("CR 114.4: an emblem's abilities function in the command zone")
            ),
            ConcreteTarget::Player(seat),
            "R1-h: a `resolve_source`-derived arm answers None here and would refuse the \
             emblem loop the drive built a CR 114.4 / CR 113.6p disjunct FOR"
        );

        // R1-i: graveyard ⇒ fails closed.
        assert!(
            matches!(
                resolve_from(this_obj(graveyard.0, Some(3)), &state),
                Err(ReplayFailure::IllegalTarget { .. })
            ),
            "R1-i: no live ability instance ⇒ refuse. The SEAT is fine — R1-g resolved it one \
             assertion ago on this same board — so the refusal is caused by the ZONE"
        );

        // Sibling agreement: an OBJECT head on that same dead source refuses too, so the two
        // subject arms say the same thing about a source that is gone.
        assert!(
            matches!(
                resolve(
                    &ranked_template(
                        this_obj(graveyard.0, Some(3)),
                        TargetSchedule::Constant(obj_rank(this_obj(graveyard.0, Some(3))))
                    ),
                    0,
                    &state
                ),
                Err(ReplayFailure::IllegalTarget { .. })
            ),
            "the `Object` arm refuses a graveyard subject too (CR 608.2b) — the two arms agree"
        );

        // CR 400.7, so the command disjunct is not a blanket zone exemption: a stale
        // incarnation on the SAME emblem refuses.
        assert!(
            matches!(
                resolve_from(this_obj(emblem.0, Some(2)), &state),
                Err(ReplayFailure::IllegalTarget { .. })
            ),
            "CR 400.7: the command arm re-binds ONE incarnation, exactly like the battlefield \
             arm — a re-created emblem does not certify the old pin"
        );
    }

    /// **T4 — [`resolve_ability_instance`] re-binds from the command zone, and still fails
    /// closed everywhere else.**
    ///
    /// The accessor answers "which live ability instance does this recorded source name",
    /// admitting `Battlefield` plus `Command` for a `ThisObject` source (emblems CR 114.4;
    /// plane / scheme / conspiracy cards CR 113.6p; face-up plane and phenomenon cards
    /// CR 901.7; Eminence commanders CR 113.6b). This row drives the accessor directly
    /// because an `Order` pin is no longer one of its askers: by CR 400.7 an ordering pin
    /// carries its recorded slot and re-binds nothing. Its remaining askers are
    /// `game::engine::slot_source_prompted` and `evaluate_schedule`'s `Seat` arm.
    ///
    /// # Non-vacuity / discrimination
    ///
    /// Rows a and b are one field apart (the zone) and both `Some`; rows b/c and b/d are one
    /// field apart and OPPOSITE; rows e and f are one field apart — the SAME object, moved —
    /// and OPPOSITE. Each negative row asserts its subject exists in the intended state
    /// before the negative assertion.
    ///
    /// REVERT-PROBES: narrow the accessor to `resolve_source`'s battlefield-only filter ⇒ row
    /// **b** fails alone; widen the command disjunct to any zone ⇒ row **c** fails; drop the
    /// CR 400.7 incarnation conjunct ⇒ row **d** fails; widen the `AllCopies` arm to the
    /// command zone ⇒ row **f** fails.
    #[test]
    fn an_ability_instance_re_binds_from_the_command_zone_and_still_fails_closed_elsewhere() {
        let mut state = GameState::new_two_player(7);
        let battlefield = zoned_object(&mut state, 900, Zone::Battlefield);
        let command = zoned_object(&mut state, 901, Zone::Command);
        let graveyard = zoned_object(&mut state, 902, Zone::Graveyard);
        let copy = zoned_object(&mut state, 910, Zone::Battlefield);

        // row a — the shipped battlefield arm, and the control that the accessor answers Some.
        assert_eq!(
            resolve_ability_instance(&this_obj(battlefield.0, Some(3)), &state),
            Some(battlefield),
            "row a: control"
        );

        // row b — THE FIX. One field from a: the source's zone.
        assert_eq!(
            resolve_ability_instance(&this_obj(command.0, Some(3)), &state),
            Some(command),
            "row b: CR 114.4 — an ability functioning in the command zone re-binds there"
        );

        // row c — one field from b: the zone again, the other way.
        assert_eq!(
            state
                .objects
                .get(&graveyard)
                .expect("reach-guard: row c's source object was built")
                .zone,
            Zone::Graveyard,
            "reach-guard: row c's source exists and is in the graveyard, so its failure is \
             about the ZONE and not about an absent object"
        );
        assert_eq!(
            resolve_ability_instance(&this_obj(graveyard.0, Some(3)), &state),
            None,
            "row c: the zone set is {{Battlefield, Command}} and nothing else"
        );

        // row d — one field from b: the pinned CR 400.7 incarnation.
        assert_ne!(
            state
                .objects
                .get(&command)
                .expect("reach-guard: row d's source object was built")
                .incarnation,
            2,
            "reach-guard: the LIVE incarnation differs from the pinned one"
        );
        assert_eq!(
            resolve_ability_instance(&this_obj(command.0, Some(2)), &state),
            None,
            "row d: CR 400.7 — a re-created source is a new object with no relation to the \
             pinned one, in the command zone exactly as on the battlefield"
        );

        // rows e/f — ONE object, moved. The widening is `ThisObject`-only, so a
        // card-identity-spelled command-zone source still fails closed: the disclosed
        // residual, in executable form.
        let by_card = YieldTarget::AllCopies {
            card_id: CardId(910),
            trigger_description: None,
        };
        assert_eq!(
            resolve_ability_instance(&by_card, &state),
            Some(copy),
            "row e: the `AllCopies` arm's control positive"
        );
        state
            .objects
            .get_mut(&copy)
            .expect("reach-guard: row f moves the SAME object row e just resolved")
            .zone = Zone::Command;
        assert_eq!(
            state
                .objects
                .get(&copy)
                .expect("reach-guard: the object still exists after the move")
                .card_id,
            CardId(910),
            "reach-guard: row f differs from row e in ZONE ONLY — same object, same card id"
        );
        assert_eq!(
            resolve_ability_instance(&by_card, &state),
            None,
            "row f: DISCLOSED RESIDUAL — the command disjunct is `ThisObject`-only, so a \
             command-zone source named by CARD identity (a conspiracy, an Eminence \
             commander) still fails closed. Disclosed, not closed."
        );
    }

    // ── R9 — the shape move offers nothing new, and moves no order ────────────────────────

    /// **R9 leg 3 — an `Order` pin is refused by its POINT, not by an absent slot.**
    ///
    /// CR 603.3b. `PinnedDecision::slot` is total after this move, so `pin_answers_point`'s
    /// slot test is what refuses an ordering pin: no PUBLISHED point carries
    /// `ChoicePoint::TriggerOrder`. `validate_pins` still returns `NotALoopDecision` for it,
    /// exactly as at the base.
    ///
    /// # Reach-guard / discrimination
    ///
    /// Both polarities in one test: the `Targets` pin against its own point answers `true` on
    /// the same instrument that answers `false` for the `Order` pin, so an always-false
    /// comparison cannot satisfy this row.
    #[test]
    fn r9_an_order_pin_is_refused_by_its_point_and_a_targets_pin_is_not() {
        let source = all_copies(7);
        let announced = DecisionSlot::first(source.clone(), ChoicePoint::AnnouncedTarget);
        let point = DecisionPoint {
            slot: announced.clone(),
            kind: DecisionPointKind::Targets {
                legal_targets: vec![crate::types::ability::TargetRef::Player(PlayerId(1))],
                min_targets: 1,
                max_targets: 1,
                ordered: false,
            },
        };
        let ordering = PinnedDecision::Order {
            slot: DecisionSlot::first(source.clone(), ChoicePoint::TriggerOrder),
            pos: 0,
        };
        let targeting = PinnedDecision::Targets {
            slot: announced.clone(),
            targets: vec![TargetPin::Player(PlayerId(1))],
        };

        assert!(
            !pin_answers_point(&ordering, &point),
            "CR 603.3b: an ordering pin answers no published point — its slot names \
             TriggerOrder, which nothing publishes"
        );
        assert!(
            pin_answers_point(&targeting, &point),
            "positive control on the same instrument: the announcement pin DOES answer it"
        );
        assert_eq!(
            ordering.slot().point,
            ChoicePoint::TriggerOrder,
            "and the refusal is carried by the POINT, which the total accessor now returns"
        );

        let schema = ShortcutDecisionSchema {
            suggested_declaration: None,
            leading_aims: Vec::new(),
            iteration_count: IterationCount::Fixed(1),
            repetition_bound: crate::analysis::decision_template::RepetitionBound::Measured,
            deliverable_capacity: 1,
            headroom: crate::analysis::decision_template::RepresentableHeadroom::Measured,
            convoke_tappable_count: 0,
            points: vec![point],
        };
        let declared = |pin: PinnedDecision| DecisionTemplate {
            owner: PlayerId(0),
            decisions: vec![pin],
            replay: ReplayMode::Scheduled {
                count: IterationCount::Fixed(1),
            },
            key: DecisionGroupKey::from_sources(
                std::slice::from_ref(&source),
                DecisionKind::LoopChoice,
            ),
        };
        let state = GameState::new_two_player(1);
        assert!(
            matches!(
                validate_pins(&schema, &declared(ordering), 1, &state),
                Err(PinValidation::NotALoopDecision { .. })
            ),
            "CR 603.3b: a declared ordering pin is still NotALoopDecision"
        );
        assert!(
            validate_pins(&schema, &declared(targeting), 1, &state).is_ok(),
            "positive control: the announcement pin declared against its own point validates"
        );
    }

    #[test]
    fn a_replacement_order_pin_must_name_its_points_place() {
        let giant = all_copies(11);
        let duo = all_copies(12);
        let point = |source: &DecisionSource, pos: u8| DecisionPoint {
            slot: DecisionSlot::first(source.clone(), ChoicePoint::ReplacementOrder),
            kind: DecisionPointKind::Order { pos, positions: 2 },
        };
        let pin = |source: &DecisionSource, pos: u8| PinnedDecision::Order {
            slot: DecisionSlot::first(source.clone(), ChoicePoint::ReplacementOrder),
            pos,
        };
        let schema = ShortcutDecisionSchema {
            suggested_declaration: None,
            leading_aims: Vec::new(),
            iteration_count: IterationCount::Fixed(1),
            repetition_bound: crate::analysis::decision_template::RepetitionBound::Measured,
            deliverable_capacity: 1,
            headroom: crate::analysis::decision_template::RepresentableHeadroom::Measured,
            convoke_tappable_count: 0,
            points: vec![point(&giant, 0), point(&duo, 1)],
        };
        let declared = |decisions: Vec<PinnedDecision>| DecisionTemplate {
            owner: PlayerId(0),
            decisions,
            replay: ReplayMode::Scheduled {
                count: IterationCount::Fixed(1),
            },
            key: DecisionGroupKey::from_sources(
                &[giant.clone(), duo.clone()],
                DecisionKind::LoopChoice,
            ),
        };
        let state = GameState::new_two_player(1);
        let swapped = validate_pins(
            &schema,
            &declared(vec![pin(&giant, 1), pin(&duo, 0)]),
            1,
            &state,
        );
        assert!(matches!(
            swapped,
            Err(PinValidation::IllegalPinValue { .. })
        ));
        let matching = validate_pins(
            &schema,
            &declared(vec![pin(&giant, 0), pin(&duo, 1)]),
            1,
            &state,
        );
        assert!(matching.is_ok());
    }

    /// CR 514.1: the cleanup point serializes externally tagged, and a cleanup pin answers only
    /// an exposed cleanup point.
    #[test]
    fn a_cleanup_discard_pin_answers_only_its_exposed_cleanup_point() {
        assert_eq!(
            serde_json::to_value(DecisionPointKind::CleanupDiscard).expect("serialize"),
            serde_json::json!("CleanupDiscard")
        );
        let source = all_copies(7);
        let cleanup = DecisionSlot::first(source.clone(), ChoicePoint::CleanupDiscard);
        let schema = |kind: DecisionPointKind| ShortcutDecisionSchema {
            suggested_declaration: None,
            leading_aims: Vec::new(),
            iteration_count: IterationCount::Fixed(1),
            repetition_bound: crate::analysis::decision_template::RepetitionBound::Measured,
            deliverable_capacity: 1,
            headroom: crate::analysis::decision_template::RepresentableHeadroom::Measured,
            convoke_tappable_count: 0,
            points: vec![DecisionPoint {
                slot: cleanup.clone(),
                kind,
            }],
        };
        let declared = |slot: DecisionSlot| DecisionTemplate {
            owner: PlayerId(0),
            decisions: vec![PinnedDecision::CleanupDiscard { slot }],
            replay: ReplayMode::Scheduled {
                count: IterationCount::Fixed(1),
            },
            key: DecisionGroupKey::from_sources(
                std::slice::from_ref(&source),
                DecisionKind::LoopChoice,
            ),
        };
        let state = GameState::new_two_player(1);
        assert!(validate_pins(
            &schema(DecisionPointKind::CleanupDiscard),
            &declared(cleanup.clone()),
            1,
            &state
        )
        .is_ok());
        assert!(matches!(
            validate_pins(
                &schema(DecisionPointKind::MayChoice),
                &declared(cleanup.clone()),
                1,
                &state
            ),
            Err(PinValidation::IllegalPinValue { .. })
        ));
        assert!(matches!(
            validate_pins(
                &schema(DecisionPointKind::CleanupDiscard),
                &declared(DecisionSlot::first(
                    all_copies(8),
                    ChoicePoint::CleanupDiscard
                )),
                1,
                &state
            ),
            Err(PinValidation::UnexposedSlot { .. })
        ));
    }

    /// **R9 leg 5 — repetition is ANSWERED under a declared identity, not refused.**
    ///
    /// CR 732.2a: `bounded_cycle_pin_slots_for_window` publishes ONE point per slot, so a declaration
    /// holds one answer per point and that answer applies at EVERY occurrence of the point's
    /// prompt.
    #[test]
    fn r9_a_declared_point_answers_every_occurrence_of_its_prompt() {
        let source = all_copies(7);
        let state = GameState::new_two_player(1);
        let template = DecisionTemplate {
            owner: PlayerId(0),
            decisions: vec![PinnedDecision::Targets {
                slot: DecisionSlot::first(source.clone(), ChoicePoint::AnnouncedTarget),
                targets: vec![TargetPin::Player(PlayerId(1))],
            }],
            replay: ReplayMode::Scheduled {
                count: IterationCount::Fixed(1),
            },
            key: DecisionGroupKey::from_sources(
                std::slice::from_ref(&source),
                DecisionKind::LoopChoice,
            ),
        };
        for occurrence in 0..3 {
            let taken = take_answer(
                &template,
                0,
                &state,
                ChoicePoint::AnnouncedTarget,
                |candidate| candidate == &source,
            );
            assert!(
                matches!(
                    taken,
                    Some(Ok(ConcreteDecision::Targets { ref targets, .. }))
                        if targets == &[ConcreteTarget::Player(PlayerId(1))]
                ),
                "occurrence {occurrence}: a declared point answers from its one entry"
            );
        }
        // The paired refusal on the same instrument, so "always Some" cannot satisfy it: a
        // point the declaration does not carry is unanswered at every occurrence.
        assert!(
            take_answer(
                &template,
                0,
                &state,
                ChoicePoint::MayGate,
                |candidate| candidate == &source,
            )
            .is_none(),
            "a point the declaration never pinned is still unanswered"
        );
    }

    /// CR 732.2a: a declaration agrees with the recorded period only by pinning each slot the way
    /// the period answered it; a target recorded at a past incarnation agrees with its live
    /// successor (CR 400.7), and a different target or "may" answer diverges.
    #[test]
    fn validate_recorded_answers_admits_only_the_periods_own_answers() {
        let mut state = GameState::new_two_player(7);
        bf_object(&mut state, 10, 10, 2);
        bf_object(&mut state, 11, 11, 0);
        let may = DecisionSlot::first(this_obj(20, None), ChoicePoint::MayGate);
        let aim = DecisionSlot::first(this_obj(21, None), ChoicePoint::AnnouncedTarget);
        let recorded = vec![
            PinnedDecision::MayChoice {
                slot: may.clone(),
                take: MayChoiceOption::Take,
            },
            PinnedDecision::Targets {
                slot: aim.clone(),
                targets: vec![TargetPin::ByIdentity(this_obj(10, Some(1)))],
            },
        ];
        let declaring = |take, target| DecisionTemplate {
            owner: PlayerId(0),
            decisions: vec![
                PinnedDecision::MayChoice {
                    slot: may.clone(),
                    take,
                },
                PinnedDecision::Targets {
                    slot: aim.clone(),
                    targets: vec![TargetPin::ByIdentity(this_obj(target, None))],
                },
            ],
            replay: ReplayMode::Static,
            key: tri_key(),
        };
        assert_eq!(
            validate_recorded_answers(
                &declaring(MayChoiceOption::Take, 10),
                &recorded,
                2,
                None,
                &state
            ),
            Ok(())
        );
        assert_eq!(
            validate_recorded_answers(
                &declaring(MayChoiceOption::Decline, 10),
                &recorded,
                2,
                None,
                &state
            ),
            Err(PinValidation::DivergesFromRecordedPeriod { slot: may.clone() })
        );
        assert_eq!(
            validate_recorded_answers(
                &declaring(MayChoiceOption::Take, 11),
                &recorded,
                2,
                None,
                &state
            ),
            Err(PinValidation::DivergesFromRecordedPeriod { slot: aim.clone() })
        );
        assert_eq!(
            validate_recorded_answers(&declaring(MayChoiceOption::Take, 10), &[], 2, None, &state),
            Err(PinValidation::DivergesFromRecordedPeriod { slot: may })
        );
    }

    /// CR 732.2a: a recorded choice is numbered among the earlier choices of its own source and
    /// point, and one past the index's range is no choice.
    #[test]
    fn recorded_choices_are_numbered_by_occurrence() {
        let may = |object| PinnedDecision::MayChoice {
            slot: DecisionSlot::first(this_obj(object, None), ChoicePoint::MayGate),
            take: MayChoiceOption::Take,
        };
        let aim = |object| PinnedDecision::Targets {
            slot: DecisionSlot::first(this_obj(object, None), ChoicePoint::AnnouncedTarget),
            targets: Vec::new(),
        };
        let mut recorded = Vec::new();
        for choice in [may(20), aim(20), may(20), may(21), may(20), aim(20)] {
            let numbered = choice
                .clone()
                .at_occurrence_among(&recorded)
                .expect("within the index's range");
            assert_eq!(
                (&numbered.slot().source, numbered.slot().point),
                (&choice.slot().source, choice.slot().point)
            );
            recorded.push(numbered);
        }
        let indices: Vec<u8> = recorded.iter().map(|pin| pin.slot().index).collect();
        assert_eq!(indices, [0, 0, 1, 0, 2, 1]);

        let asked = vec![may(20); usize::from(u8::MAX) + 1];
        assert_eq!(
            may(20)
                .at_occurrence_among(&asked[1..])
                .map(|pin| pin.slot().index),
            Some(u8::MAX)
        );
        assert_eq!(may(20).at_occurrence_among(&asked), None);
    }

    /// CR 732.2a + CR 603.5: a period that asks one source the same "may" twice records two
    /// choices, and a declared pin answers the one occurrence its slot names; a slot two recorded
    /// answers share names neither.
    #[test]
    fn validate_recorded_answers_names_each_occurrence() {
        use MayChoiceOption::{Decline, Take};
        let state = GameState::new_two_player(7);
        let slot = |index| DecisionSlot {
            source: this_obj(20, None),
            point: ChoicePoint::MayGate,
            index,
        };
        let may = |index, take| PinnedDecision::MayChoice {
            slot: slot(index),
            take,
        };
        let declared = |recorded: &[PinnedDecision], decisions: Vec<PinnedDecision>| {
            let template = DecisionTemplate {
                owner: PlayerId(0),
                decisions,
                replay: ReplayMode::Static,
                key: tri_key(),
            };
            validate_recorded_answers(&template, recorded, 2, None, &state)
        };
        let diverges = |index| Err(PinValidation::DivergesFromRecordedPeriod { slot: slot(index) });

        let sharing = [may(0, Take), may(0, Decline)];
        assert_eq!(declared(&sharing, vec![may(0, Take)]), diverges(0));

        let mixed = [may(0, Take), may(1, Decline)];
        assert_eq!(
            declared(&mixed, vec![may(0, Take), may(1, Decline)]),
            Ok(())
        );
        assert_eq!(declared(&mixed, vec![may(0, Take)]), Ok(()));
        assert_eq!(
            declared(&mixed, vec![may(0, Take), may(1, Take)]),
            diverges(1)
        );

        let identical = [may(0, Take), may(1, Take)];
        assert_eq!(
            declared(&identical, vec![may(0, Take), may(1, Take)]),
            Ok(())
        );
        assert_eq!(
            declared(&identical, vec![may(0, Decline), may(1, Take)]),
            diverges(0)
        );
        assert_eq!(
            declared(&identical, vec![may(0, Take), may(1, Decline)]),
            diverges(1)
        );
    }
}
