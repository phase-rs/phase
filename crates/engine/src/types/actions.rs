use serde::{Deserialize, Serialize};

use super::ability::{
    LibraryPosition, TargetRef, TriggerDefinitionOccurrenceRef, TriggerDefinitionRef,
};
use super::counter::CounterType;
use super::game_state::{
    AutoMayChoice, AutoPassRequest, CastPaymentMode, CombatDamageAssignmentMode,
    CompanionDeclaration, CounterCostChoice, CounterMoveChoice, CounterRemovalResponse,
    LoopRecordingKey, MayTriggerAutoChoiceScope, MayTriggerAutoChoiceSelector, MayTriggerOrigin,
    PriorityPassingMode, ReplacementAutoChoiceId, ShardChoice, YieldScope, YieldTarget,
};
use super::identifiers::{CardId, ObjectId, ObjectIncarnationRef};
use super::keywords::Keyword;
use super::mana::{ManaPipId, ManaSourceSelection, ManaType, TapsForManaSelection};
use super::match_config::DeckCardCount;
use super::phase::Phase;
use super::player::{PlayerCounterKind, PlayerId};
use super::sector::Sector;
use super::un_actions::{SayPhraseReport, UnAction};
use super::zones::Zone;
use crate::analysis::decision_template::{
    AnnouncementSubject, DecisionGroupKey, DecisionSlot, DecisionTemplate, PinnedDecision, Ranking,
    TargetPin, TargetSchedule,
};
use crate::game::combat::AttackTarget;
use crate::game::game_object::AttachTarget;

/// CR 733.2a-c: response to the narrowly-scoped, pre-cast Chain-copy
/// shortcut. This intentionally does not reuse the legacy loop-shortcut
/// vocabulary: the route is an engine-proved finite reducer transcript, not a
/// general loop certificate.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(tag = "type", content = "data")]
pub enum PrecastCopyShortcutResponse {
    Propose { route_id: u64 },
    Decline,
    Accept,
    Shorten { breakpoint_id: u64 },
}

/// CR 701.57a + CR 702.85a: Player decision for any "you may cast that card
/// without paying its mana cost" mid-resolution choice (Discover, Cascade).
/// Bool flags are not composable — this enum can grow new branches (e.g.,
/// "Cast face-down", "Put into hand" already exists for Discover) without
/// changing call sites that already exhaustively match.
#[derive(Debug, Copy, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum CastChoice {
    /// CR 701.57a + CR 702.85a: Cast the offered card without paying its mana
    /// cost. The cast pipeline still enforces target legality, the
    /// cast-during-resolution resulting-MV constraint (`ManaValue` carried on
    /// the `ExileWithAltCost` permission with `resolution_cleanup`), and other
    /// CR 601.2 checks.
    Cast,
    /// CR 701.57a + CR 702.85a: Decline the offer. For Discover the card goes
    /// to hand; for Cascade the card joins the misses on the bottom of the
    /// library in a random order.
    Decline,
}

/// CR 103.5 + Serum Powder Oracle text: Player decision at a `MulliganDecision`
/// prompt. The three branches correspond to the three actions a player can take
/// while still pending in the mulligan-decision phase:
/// - `Keep` — lock in the current opening hand (CR 103.5).
/// - `Mulligan` — shuffle the hand back, redraw the starting hand size, and
///   remain pending (CR 103.5).
/// - `UseSerumPowder` — exile every card in hand and redraw the same number,
///   without taking a mulligan and without incrementing the mulligan counter.
///   Only available when `object_id` references a card named "Serum Powder" in
///   the actor's hand (CR 103.5b and Serum Powder Oracle text). The player
///   remains pending and may keep, mulligan, or use another Serum Powder next.
/// - `FreeReveal` — reveal the hand, return it and redraw without taking a
///   regular mulligan (the Dandan free-reveal rule).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(tag = "type", content = "data")]
pub enum MulliganChoice {
    Keep,
    Mulligan,
    /// CR 103.5b: A "you could mulligan" action. `object_id` is the Serum
    /// Powder being used; it goes to exile with the rest of the hand.
    UseSerumPowder {
        object_id: ObjectId,
    },
    /// CR 103.5 as modified by the Dandan free-reveal rule: reveal the hand,
    /// return it and redraw; the mulligan count is unchanged and nothing is
    /// bottomed. Legal only where `GameFormat::free_reveal_mulligan()` offers
    /// it, before this player's first regular mulligan, while the hand qualifies.
    FreeReveal,
}

/// CR 118.9: Player decision at a `WaitingFor::AlternativeCastChoice` prompt —
/// pay the spell's printed mana cost or the keyword-granted alternative cost.
/// Typed enum (not `bool`, per the no-bool-flags rule) so the action serializes
/// self-describingly and survives future expansion (e.g., a third "Decline"
/// path) without breaking exhaustive matches. The specific keyword whose
/// alternative cost is in play lives on the `WaitingFor::AlternativeCastChoice`
/// state, not on this action — the decision is structurally identical across
/// keywords; only post-payment semantics diverge (per CR 702.74a Evoke,
/// CR 702.96a Overload, CR 702.103a Bestow, and the custom Warp keyword).
#[derive(Debug, Copy, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum AlternativeCastDecision {
    /// Pay the spell's printed mana cost. Resolution proceeds normally.
    Normal,
    /// Pay the keyword-granted alternative cost. Resolution applies the
    /// keyword's post-payment effects (Overload's target→each text change per
    /// CR 702.96b-c, Evoke's ETB-sacrifice trigger per CR 702.74a, Bestow's
    /// Aura transformation per CR 702.103b, Warp's exile-at-end-step rider).
    Alternative,
}

/// CR 118.12a: Player decision at an `UnlessPaymentChooseCost` prompt — the
/// disjunctive ("unless they X or Y") unless-cost choice. `Decline` falls
/// through to the effect happening (mirrors `PayUnlessCost { pay: false }`);
/// `Pay { index }` selects the sub-cost by its position in
/// `WaitingFor::UnlessPaymentChooseCost::costs` and routes back into the
/// standard single-cost `handle_unless_payment` path.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(tag = "type", content = "data")]
pub enum UnlessCostBranch {
    Decline,
    Pay { index: usize },
}

/// CR 118.12: decision for an optional cost paid while an effect resolves.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(tag = "type", content = "data")]
pub enum ResolutionOptionalPaymentChoice {
    Decline,
    Pay { index: usize },
}

/// CR 400.11 + CR 406.3: One discriminated selection committed for an
/// outside-game choice. The two source pools (sideboard and face-up exile) are
/// expressed as parallel variants so the action wire format is uniform.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(tag = "type", content = "data")]
pub enum OutsideGameSelection {
    /// CR 400.11a: A copy from the player's sideboard, identified by its slot.
    Sideboard { sideboard_index: usize },
    /// CR 406.3: A face-up exile object the player owns.
    FaceUpExile { object_id: ObjectId },
    /// CR 400.11b: A card in the booster pack this effect just opened,
    /// identified by its slot in the opened pack. The pack's cards are not in
    /// any zone and have no `ObjectId` until one is taken, so the slot index is
    /// the only stable identity — and it keeps two identically named cards in
    /// the same pack distinguishable.
    BoosterPack { pack_slot: usize },
    /// CR 702.139a + CR 400.11: the player's revealed, not-yet-used companion.
    /// There is at most one per player, so the selection needs no identity.
    Companion,
    /// MTR 7.2 + CR 305.6 + CR 400.11a: A basic land from the Limited
    /// outside-the-game basic-land supply.
    LimitedBasicLand {
        land_type: crate::types::ability::BasicLandType,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct LibraryTopArrangement {
    pub holder: PlayerId,
    pub top: Vec<ObjectId>,
    pub bottom: Vec<ObjectId>,
}

/// CR 704.5u: one creature-to-sector binding inside a
/// `GameAction::AssignSectors` submission. The handler re-validates every
/// binding against live state (fail-closed V1–V7) before writing
/// `GameObject.sector`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SectorAssignment {
    pub creature: ObjectId,
    pub sector: Sector,
}

#[derive(
    Debug, Clone, PartialEq, Serialize, Deserialize, strum::IntoStaticStr, strum::EnumDiscriminants,
)]
#[serde(tag = "type", content = "data")]
// Issue #4878: `GameActionKind` is the allocation-free discriminant used by
// `GameAction::cmp_stable` to order actions by variant before comparing
// payloads, so deterministic AI/legal-action sorting never depends on
// `HashSet`/`HashMap` iteration order (previously ordered via `Debug` strings).
// `EnumIter` lets the interaction-continuity test walk every kind (a new action fails it until
// classified).
#[strum_discriminants(name(GameActionKind), derive(PartialOrd, Ord, strum::EnumIter))]
pub enum GameAction {
    PassPriority,
    /// CR 608.2d + CR 701.42: select the exact pair to process for meld.
    ChooseMeldPair {
        source_id: ObjectId,
        partner_id: ObjectId,
    },
    /// CR 508.4a / CR 508.7: select the engine-enumerated destination for a
    /// permanent entering the battlefield attacking, or for an attacking
    /// creature whose attacked player or permanent is reselected.
    ChooseEntryAttackTarget {
        target: AttackTarget,
    },
    PlayLand {
        object_id: ObjectId,
        card_id: CardId,
    },
    CastSpell {
        object_id: ObjectId,
        card_id: CardId,
        targets: Vec<ObjectId>,
        #[serde(default)]
        payment_mode: CastPaymentMode,
    },
    /// CR 702.143a-b: Foretell special action — during your turn while you
    /// have priority, pay {2} and exile this card from your hand. The card
    /// becomes foretold in exile and may be cast on a later turn for its
    /// foretell cost.
    Foretell {
        object_id: ObjectId,
        card_id: CardId,
    },
    ActivateAbility {
        source_id: ObjectId,
        ability_index: usize,
        /// CR 602.2b + CR 601.2g-h: the activation's mana-payment preference,
        /// the same opt-in as `CastSpell`'s. `Manual` stops in `ManaPayment`
        /// after targets so the player activates mana abilities themself.
        #[serde(default, skip_serializing_if = "CastPaymentMode::is_auto")]
        payment_mode: CastPaymentMode,
    },
    DeclareAttackers {
        attacks: Vec<(ObjectId, AttackTarget)>,
        /// CR 702.22c: As a player declares attackers, they may declare that one
        /// or more attacking creatures with banding (or one with banding and any
        /// number of others) form an attacking band. Each inner `Vec` is one band
        /// of attacker `ObjectId`s. Empty (the default) means no bands declared.
        #[serde(default)]
        bands: Vec<Vec<ObjectId>>,
    },
    DeclareBlockers {
        assignments: Vec<(ObjectId, ObjectId)>,
    },
    /// CR 502.3: Choose whether a permanent with "You may choose not to untap"
    /// untaps during the active player's untap step.
    ChooseUntap {
        object_id: ObjectId,
        untap: bool,
    },
    /// CR 508.1g + CR 701.43d: The active player's decision whether to pay the
    /// optional "exert this creature as it attacks" cost for the attacker named
    /// in the pending `WaitingFor::ExertChoice`. `exert: false` declines.
    ChooseExert {
        exert: bool,
    },
    /// CR 508.1g + CR 702.154a: The active player's decision whether to pay
    /// the pending Enlist optional attack cost by tapping one eligible
    /// creature. `None` declines because Enlist allows tapping "up to one."
    ChooseEnlist {
        target: Option<ObjectId>,
    },
    /// CR 701.30b: The clashing player's choice of which opponent to clash with,
    /// answering a pending `WaitingFor::ClashChooseOpponent`. `opponent` must be
    /// one of that prompt's `candidates`.
    ChooseClashOpponent {
        opponent: PlayerId,
    },
    /// CR 608.2d: The controller's choice of which opponent makes a resolving
    /// "an opponent chooses …" zone selection, answering a pending
    /// `WaitingFor::ChooseFromZoneOpponentChooser`. `opponent` must be one of
    /// that prompt's `candidates`.
    ChooseZoneOpponentChooser {
        opponent: PlayerId,
    },
    /// CR 608.2d + CR 700.3: "An opponent separates" — the controller's answer
    /// to `WaitingFor::SeparatePilesChooseOpponent`.
    ChoosePileOpponent {
        opponent: PlayerId,
    },
    /// CR 601.2c + CR 115.1: The spell controller's answer to
    /// `WaitingFor::ChooseAnnouncingOpponent` — which opponent announces the
    /// "of an opponent's choice" target slot. `opponent` must be one of that
    /// prompt's `candidates`.
    ChooseAnnouncingOpponent {
        opponent: PlayerId,
    },
    /// CR 601.2 + CR 115.10a: the caster's answer to `WaitingFor::ChooseGiftRecipient`
    /// — which opponent is chosen for the prompt's `purpose` (Gift recipient,
    /// CR 702.174a, or an effect-as-cost's player, CR 601.2h). `opponent` must be
    /// one of the prompt's `candidates`.
    ChooseGiftRecipient {
        opponent: PlayerId,
    },
    /// CR 702.132a: Assist — the caster's answer to `WaitingFor::AssistChoosePlayer`.
    /// `Some(p)` chooses player `p` (one of the prompt's `candidates`) to help pay
    /// the generic mana; `None` declines and proceeds to normal payment.
    ChooseAssistPlayer {
        player: Option<PlayerId>,
    },
    /// CR 702.132a: Assist — the chosen player's answer to `WaitingFor::AssistPayment`.
    /// `generic` is how much of the spell's generic mana they pay (0 = nothing),
    /// capped at the prompt's `max_generic`.
    CommitAssistPayment {
        generic: u32,
    },
    /// CR 103.5 + 103.5b: A player's decision at a `WaitingFor::MulliganDecision`
    /// prompt. See [`MulliganChoice`] for the three branches.
    MulliganDecision {
        choice: MulliganChoice,
    },
    /// CR 402.3: A player may arrange their hand in any convenient fashion at any time.
    /// Hand order has no game-rules significance for mainline gameplay, so
    /// this action is purely a display-preference update on the actor's own
    /// hand. `order` MUST be a permutation of the actor's current hand —
    /// same multiset of ObjectIds, no additions or removals. Like
    /// `SetPhaseStops` and `CancelAutoPass`, it bypasses the WaitingFor
    /// dispatch and the priority/turn checks: a player can rearrange their
    /// hand whenever they want, including while the opponent holds priority
    /// or while another interactive choice is open.
    ReorderHand {
        order: Vec<ObjectId>,
    },
    TapLandForMana {
        selection: ManaSourceSelection,
        /// CR 605.3a + CR 602.2b + CR 601.2g-h: the land mana ability's
        /// mana-payment preference, the same opt-in as `ActivateAbility`'s.
        /// `Manual` stops in the ability's own `ManaAbilityManaPayment` window
        /// before its mana cost is paid; a land ability with no mana in its cost
        /// has nothing to direct. Only a land ability whose mana cost is generic
        /// only (Overflowing Basin's {1}) honours Manual; any other mana cost
        /// (Sunken Ruins' {U/B}, Arena of Glory's {R}) is paid automatically in
        /// every mode (see `casting::ManaAbilityPaymentModes::AutoOnly`).
        #[serde(default, skip_serializing_if = "CastPaymentMode::is_auto")]
        payment_mode: CastPaymentMode,
    },
    /// CR 605.3a: Activate one exact engine-authored mana-source capability.
    /// Unlike the legacy land-only action, this covers mana abilities on every
    /// permanent type and preserves the selected output provenance.
    ActivateManaSource {
        selection: ManaSourceSelection,
    },
    /// Return from a sacrificial-mana choice to the exact saved payment state
    /// without re-planning or mutating the mana pool.
    BackToManaPayment,
    /// CR 605.3a: Undo a manual mana ability activation — untap source, remove produced mana.
    /// Only valid for lands in `lands_tapped_for_mana` whose mana hasn't been spent.
    UntapLandForMana {
        object_id: ObjectId,
    },
    /// CR 118.3a: Pin a specific pool `ManaUnit` (by id) so the finalize spend
    /// prefers it. The unit stays in the pool — this records a priority hint on
    /// `PendingCast.pinned_pool_units`, it does not remove mana.
    SpendPoolMana {
        pip_id: ManaPipId,
    },
    /// CR 118.3a: Remove a previously-recorded pin. Always legal (no-op if the
    /// pin is absent).
    UnspendPoolMana {
        pip_id: ManaPipId,
    },
    ArrangeLibraryTop {
        arrangements: Vec<LibraryTopArrangement>,
    },
    SelectCards {
        cards: Vec<ObjectId>,
    },
    /// CR 118.3 + CR 122.1: Choose exactly how many counters each selected
    /// object contributes to a remove-counter cost that says "from among".
    ChooseRemoveCounterCostDistribution {
        distribution: Vec<CounterCostChoice>,
    },
    /// CR 705.1: Krark's Thumb keep-choice — `keep_indices[i]` is the coin the player
    /// keeps from set `i` of the prompt (ignoring the rest of that set, CR 614.1a).
    /// Length must equal the number of sets.
    SelectCoinFlips {
        keep_indices: Vec<usize>,
    },
    /// CR 706.6: Die-roll ignore choice — indices into `results` the roller
    /// IGNORES (the rest survive). Note the inversion from
    /// [`GameAction::SelectCoinFlips`], which names the flips KEPT: CR 705.1
    /// instructs the player to keep one, while CR 706.6 instructs them to ignore
    /// the lowest. Length must equal `ignore_count`, and every index must be one
    /// the engine offered in `ignorable_indices`.
    SelectDieRolls {
        ignore_indices: Vec<usize>,
    },
    /// CR 400.11 + CR 406.3: Player commits one or more selections from the
    /// offered outside-game pool. Each selection is a discriminated source —
    /// a sideboard slot (wishboard) or a face-up exile object (Karn / Coax).
    ChooseOutsideGameCards {
        selections: Vec<OutsideGameSelection>,
    },
    SelectTargets {
        targets: Vec<TargetRef>,
    },
    ChooseTarget {
        target: Option<TargetRef>,
    },
    ChooseReplacement {
        index: usize,
    },
    /// CR 616.1: remember the complete ordering or plain optional decision.
    ChooseReplacementAndRemember {
        choice: ReplacementAutoChoice,
    },
    /// Forget only the authenticated actor's replacement preferences.
    SetReplacementAutoChoice {
        selector: Option<ReplacementAutoChoiceId>,
    },
    /// CR 614.12a: choose which eligible opponent controls an entering
    /// permanent. This is distinct from CR 616 replacement ordering.
    ChooseEntryController {
        opponent: PlayerId,
    },
    /// CR 603.3b: Player submits the chosen order for their pending triggers.
    /// `order` is a permutation of indices into the `OrderTriggers.triggers`
    /// vec the player was prompted with; index 0 = first placed (bottom of
    /// that controller's group on the stack — resolves last, CR 405.3 LIFO).
    OrderTriggers {
        order: Vec<usize>,
    },
    /// CR 601.2b + CR 601.2f: Caster submits their cost-determination election.
    /// `order` is a permutation of indices into the
    /// `WaitingFor::OrderCostReductions.reductions` vec the caster was prompted
    /// with; index 0 = applied first ("If multiple cost reductions apply, the
    /// player may apply them in any order"). `hybrid_announcement` is the
    /// announced nonhybrid equivalent for each entry of that prompt's
    /// `hybrid_symbols` vec, in the same order ("the player announces the
    /// nonhybrid equivalent cost they intend to pay"), or empty to announce
    /// nothing and leave every hybrid symbol in the locked cost.
    OrderCostReductions {
        order: Vec<usize>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        hybrid_announcement: Vec<crate::types::mana::ManaCostShard>,
    },
    /// CR 601.2 + CR 602.2b: withdraw a pending spell cast or a pre-cost
    /// keyword-activation announcement (Equip/Crew/Station/Saddle selection),
    /// restoring priority with nothing to unwind.
    CancelCast,
    Equip {
        equipment_id: ObjectId,
        target_id: ObjectId,
    },
    /// CR 702.122a: Crew a Vehicle by tapping creatures with total power >= N.
    /// During Priority: creature_ids is empty (triggers state transition).
    /// During CrewVehicle: creature_ids contains the selected creatures.
    CrewVehicle {
        vehicle_id: ObjectId,
        creature_ids: Vec<ObjectId>,
    },
    /// CR 702.184a: Activate a Spacecraft's station ability.
    /// During Priority: creature_id is None (triggers state transition to
    /// `WaitingFor::StationTarget`). During StationTarget: creature_id is
    /// `Some(id)` — the single creature being tapped to station.
    ActivateStation {
        spacecraft_id: ObjectId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        creature_id: Option<ObjectId>,
    },
    /// CR 702.171a: Saddle a Mount by tapping creatures with total power >= N.
    /// During Priority: creature_ids is empty (triggers state transition to
    /// `WaitingFor::SaddleMount`). During SaddleMount: creature_ids contains
    /// the selected creatures.
    SaddleMount {
        mount_id: ObjectId,
        creature_ids: Vec<ObjectId>,
    },
    Transform {
        object_id: ObjectId,
    },
    PlayFaceDown {
        object_id: ObjectId,
        card_id: CardId,
    },
    /// CR 116.2b: turning a face-down permanent face up is a SPECIAL ACTION — it uses
    /// no stack and gets no priority window of its own.
    ///
    /// CR 107.3d: "If a cost associated with a special action, such as a suspend cost or a
    /// morph cost, has an {X} or an X in it, the value of X is chosen by the player taking
    /// the special action **immediately before they pay that cost**." `None` (explicit
    /// null on the wire) requests a private announcement. Answering commits and pays
    /// in one step, just like submitting an already chosen `Some(x)` directly.
    ///
    /// `x` must be `Some(0)` when the turn-face-up cost has no `{X}`. For a cost
    /// that does have one, `x` is the announced value bound by CR 702.37f (morph) /
    /// CR 702.168e (disguise): "other abilities of that permanent may also refer to X."
    ///
    /// A client that omits the field still announces **X = 0**.
    TurnFaceUp {
        object_id: ObjectId,
        #[serde(default = "default_turn_face_up_x")]
        x: Option<u32>,
    },
    SubmitSideboard {
        main: Vec<DeckCardCount>,
        sideboard: Vec<DeckCardCount>,
    },
    ChoosePlayDraw {
        play_first: bool,
    },
    /// CR 103.1: answer to `WaitingFor::ChooseStartingPlayer` — the seat that takes the first turn.
    ChooseStartingPlayer {
        player: PlayerId,
    },
    /// CR 121.2d + CR 805.6a: answer to `WaitingFor::ChooseDrawStepOrder` —
    /// the team member who draws next in the draw step.
    ChooseDrawStepPlayer {
        player: PlayerId,
    },
    ChooseOption {
        choice: String,
    },
    /// CR 701.38b: Cast a vote for one object candidate in an object-pool vote
    /// (`VoteSubject::Objects` — Council's Judgment, Prime Minister's Cabinet
    /// Room). `candidate_index` indexes `WaitingFor::VoteChoice.candidate_objects`
    /// (and the parallel `option_labels`). Index-based — not name-based — so
    /// two candidates with the same printed name are disambiguated. Named votes
    /// continue to use `ChooseOption { choice }`; object votes reject the string
    /// path because their candidates are not canonical option words.
    SubmitVoteCandidate {
        candidate_index: u32,
    },
    /// Alchemy spellbook draft: the player's chosen card name in response to
    /// `WaitingFor::SpellbookDraft`. The named card is conjured into the
    /// pending destination.
    SubmitSpellbookDraft {
        card: String,
    },
    /// CR 700.3 + CR 700.3a: Submit one pile (pile A) of a
    /// `SeparateIntoPiles` partition. Pile B is derived by the engine as
    /// `eligible \ pile_a` — CR 700.3a requires the partition to be
    /// exhaustive and disjoint, and CR 700.3d permits either pile to be
    /// empty. Plain `Vec` payload (transport-only); the engine ledger uses
    /// `im::Vector` per the persistent-container convention.
    SubmitPilePartition {
        pile_a: Vec<ObjectId>,
    },
    /// CR 700.3: Chooser selects one of the two piles produced by a
    /// `SeparateIntoPiles` partition. Typed [`PileSide`] rather than `bool`
    /// so the action shape is self-documenting and the parser/AI cannot
    /// accidentally swap pile semantics.
    ChoosePile {
        pile: crate::types::game_state::PileSide,
    },
    /// CR 701.55a: Choose one branch of a resolution-time "A or B" instruction.
    ChooseBranch {
        index: usize,
    },
    /// CR 119.7 + CR 119.8: Submit one of the engine-enumerated life-total redistribution
    /// options. `option_index` indexes `WaitingFor::RedistributeLifeTotals.options`.
    SubmitLifeRedistribution {
        option_index: usize,
    },
    /// CR 609.7a: Choose a source of damage for a prevention or replacement effect.
    ChooseDamageSource {
        source: ObjectId,
    },
    SelectModes {
        indices: Vec<usize>,
    },
    /// CR 601.2b: Resolve a `WaitingFor::OptionalCostChoice` by selecting an
    /// option index. For `AdditionalCost::Optional`, index 0 = pay the cost,
    /// index 1 = skip. For `AdditionalCost::Choice`, the index selects which
    /// alternative cost to pay. For `AdditionalCost::Kicker`, index 0 = pay
    /// kicker, index 1 = decline (handled separately for repeatable kicker).
    DecideOptionalCost {
        index: usize,
    },
    /// CR 716.3a: Choose creature face (true) or Adventure half (false).
    ChooseAdventureFace {
        creature: bool,
    },
    /// CR 712.9: Choose front face (false) or back face (true) for MDFC land play.
    ChooseModalFace {
        back_face: bool,
    },
    /// CR 118.9: Resolve a `WaitingFor::AlternativeCastChoice` by selecting
    /// the printed cost or the keyword-granted alternative cost. The specific
    /// keyword (Warp, Evoke per CR 702.74a, Overload per CR 702.96a, Bestow
    /// per CR 702.103a) lives on the waiting state — the action is uniform
    /// because the player's *decision* (which cost) is uniform; only the
    /// keyword's post-payment semantics diverge and are dispatched in the
    /// engine handler.
    ChooseAlternativeCast {
        choice: AlternativeCastDecision,
    },
    /// CR 601.2b: Resolve a `WaitingFor::CastingVariantChoice` by selecting
    /// one of the engine-authored options by index.
    ChooseCastingVariant {
        index: usize,
    },
    /// CR 707.10c: Resolve a `WaitingFor::CopyRetarget` by leaving every
    /// remaining slot's target unchanged. Single action so the UI can offer
    /// "Keep Current Targets" without N round-trips through `ChooseTarget`.
    KeepAllCopyTargets,
    /// CR 110.4: Choose which permanent type slot to consume for a multi-type
    /// graveyard cast/play via OncePerTurnPerPermanentType (Muldrotha).
    ChoosePermanentTypeSlot {
        slot: super::card_type::CoreType,
    },
    /// CR 702.49: Activate a Ninjutsu-family keyword from hand or command zone during combat.
    ActivateNinjutsu {
        /// The card object with Ninjutsu in hand or command zone.
        ninjutsu_object_id: ObjectId,
        /// The unblocked attacker to return.
        creature_to_return: ObjectId,
    },
    /// CR 702.190a: Cast a spell from HAND via the Sneak alternative cost.
    /// Legal only during the declare-blockers step (CR 702.190a). Applies to
    /// any card type (creature, artifact, sorcery, instant, …) — the printed
    /// keyword's cost grants permission regardless of the card's core type.
    ///
    /// `creature_to_return` must be an unblocked attacker controlled by the
    /// casting player; it is returned to its owner's hand as part of paying
    /// the Sneak cost (CR 702.190a).
    ///
    /// CR 702.190b applies only to permanent spells: they enter tapped and
    /// attacking alongside the returned creature. Non-permanent Sneak casts
    /// resolve normally.
    CastSpellAsSneak {
        hand_object: ObjectId,
        card_id: CardId,
        creature_to_return: ObjectId,
        #[serde(default)]
        payment_mode: CastPaymentMode,
    },
    /// CR 702.188a: Cast a spell from HAND via the Web-slinging alternative cost.
    /// The returned creature must be a tapped creature controlled by the caster.
    CastSpellAsWebSlinging {
        hand_object: ObjectId,
        card_id: CardId,
        creature_to_return: ObjectId,
        #[serde(default)]
        payment_mode: CastPaymentMode,
    },
    /// CR 601.2b + CR 118.9a: Cast a spell from hand for free via a
    /// `StaticMode::CastFromHandFree` permission source (Zaffai and the
    /// Tempests — "Once during each of your turns, you may cast an instant or
    /// sorcery spell from your hand without paying its mana cost").
    ///
    /// The implicit Omniscience silent-free path uses `GameAction::CastSpell`
    /// with `CastingVariant::Normal` and a `NoCost` short-circuit — this
    /// dedicated action variant is reserved for `OncePerTurn` permissions where
    /// the player's "may cast" choice and the source-slot consumption must be
    /// visible at the action layer.
    CastSpellForFree {
        object_id: ObjectId,
        card_id: CardId,
        source_id: ObjectId,
        #[serde(default)]
        payment_mode: CastPaymentMode,
    },
    /// CR 702.94a + CR 603.11: Accept a pending `WaitingFor::MiracleReveal`
    /// and cast `object_id` from hand for the card's miracle mana cost. Mirror
    /// of `CastSpellAsSneak` / `CastSpellForFree` — dedicated variant because
    /// the cast is opted into from a specialized prompt, not from Priority.
    /// Decline is via the shared `DecideOptionalEffect { accept: false }`.
    CastSpellAsMiracle {
        object_id: ObjectId,
        card_id: CardId,
        #[serde(default)]
        payment_mode: CastPaymentMode,
    },
    /// CR 702.35a: Accept a pending `WaitingFor::CastOffer` (Madness) and cast
    /// `object_id` from exile for its madness cost. Decline is via the shared
    /// `DecideOptionalEffect { accept: false }`.
    CastSpellAsMadness {
        object_id: ObjectId,
        card_id: CardId,
        #[serde(default)]
        payment_mode: CastPaymentMode,
    },
    /// CR 608.2d: Accept or decline an optional effect ("You may X").
    DecideOptionalEffect {
        accept: bool,
    },
    /// CR 118.12: decline or choose one server-advertised branch of an optional
    /// disjunctive cost while an effect resolves.
    ChooseResolutionOptionalPaymentBranch {
        choice: ResolutionOptionalPaymentChoice,
    },
    /// CR 702.47a–e: Respond to a `WaitingFor::SpliceOffer`. `Some(card)` splices
    /// that card from hand onto the spell being cast (re-presenting the offer for
    /// any remaining eligible cards, CR 702.47e); `None` declines/finishes
    /// splicing and proceeds to target selection.
    RespondToSpliceOffer {
        card: Option<ObjectId>,
    },
    DecideOptionalEffectAndRemember {
        choice: AutoMayChoice,
        #[serde(default)]
        scope: MayTriggerAutoChoiceScope,
    },
    /// CR 118.12: Pay or decline an "unless pays" cost (e.g., Mana Leak, No More Lies).
    PayUnlessCost {
        pay: bool,
    },
    /// Un-card (no CR entry): one host-stamped saying of an in-flight spoken
    /// unless-cost whose pace is timed (Toy Boat's "Say \"Toy Boat\" quickly").
    ///
    /// A timed payment is answered with this instead of
    /// `PayUnlessCost { pay: true }`, because the engine validates each saying's
    /// host-stamped instant against the window it stores
    /// (`types::un_actions::SayPhrasePayment`). The division of responsibility
    /// is the one `WaitingFor::PhysicalContest` uses: the host observes the
    /// human's wall clock, the deterministic engine decides. `payment` names
    /// the engine-authored instance (a delayed frame from an earlier payment is
    /// ignored), `seq`/`at_ms` are the host's observation (epoch milliseconds),
    /// and `report` says whether the host observed a saying or only that its
    /// clock passed the window — an expiry can lapse the payment but never pay
    /// it. A host that relays this action from a remote seat replaces `at_ms`
    /// with its own clock ([`GameAction::stamped_by_host`]).
    SayPhrase {
        payment: u64,
        #[serde(default)]
        seq: u32,
        #[serde(deserialize_with = "super::un_actions::deserialize_host_ms")]
        at_ms: u64,
        #[serde(default)]
        report: SayPhraseReport,
    },
    /// CR 118.12a: Choose **which** sub-cost branch to pay from a disjunctive
    /// unless-cost ("unless they X or Y"). The `UnlessCostBranch` discriminant
    /// is `Decline` (fall through to the effect) or `Pay { index }` (re-enter
    /// the standard single-cost payment path with the chosen sub-cost).
    /// Drives Tergrid's Lantern's "sacrifice ... or discard ..." disjunction.
    ChooseUnlessCostBranch {
        choice: UnlessCostBranch,
    },
    /// CR 118.12a: Choose which branch of a disjunctive activation cost to pay.
    ChooseActivationCostBranch {
        index: usize,
    },
    /// CR 508.1d + CR 508.1h + CR 509.1c + CR 509.1d: Pay or decline the aggregate
    /// combat tax (Ghostly Prison, Propaganda, Sphere of Safety, Windborn Muse).
    /// On accept the engine deducts the locked-in total and completes the paused
    /// attack/block declaration; on decline the engine strips the taxed creatures
    /// from the declaration and completes with the remaining, untaxed subset.
    PayCombatTax {
        accept: bool,
    },
    /// CR 701.54a: Choose a creature to be the ring-bearer.
    ChooseRingBearer {
        target: ObjectId,
    },
    /// CR 702.95a + CR 608.2d: Choose a Soulbond partner while the PairWith
    /// effect is resolving. This is not targeting.
    ChoosePair {
        partner: Option<ObjectId>,
    },
    /// CR 701.49a: Choose which dungeon to venture into.
    ChooseDungeon {
        dungeon: crate::game::dungeon::DungeonId,
    },
    /// CR 309.5a: Choose which room to advance to at a branch point.
    ChooseDungeonRoom {
        room_index: u8,
    },
    /// CR 709.5e: Special action to pay a locked Room door's unlock cost.
    UnlockRoomDoor {
        object_id: ObjectId,
        door: crate::game::game_object::RoomDoor,
    },
    /// CR 901.9 / CR 116.2i: Active-player special action to roll the planar
    /// die during a main phase while the stack is empty.
    RollPlanarDie,
    /// CR 709.5f-g: Response to `WaitingFor::ChooseRoomDoor` — the player picked
    /// which door (half) of the targeted Room to act on, and the operation to
    /// apply to it. The `(op, door)` pair must be one of the prompt's `options`.
    ChooseRoomDoor {
        object_id: ObjectId,
        op: crate::types::ability::DoorLockOp,
        door: crate::game::game_object::RoomDoor,
    },
    /// CR 702.51a: Tap creature/artifact for convoke or waterbend mana.
    /// CR 302.6: Summoning sickness does not apply (convoke doesn't use the tap ability mechanism).
    TapForConvoke {
        object_id: ObjectId,
        mana_type: super::mana::ManaType,
    },
    /// CR 702.180a/b: Harmonize — optionally tap a creature to reduce casting cost by its power.
    /// None = skip (decline the cost reduction).
    HarmonizeTap {
        creature_id: Option<ObjectId>,
    },
    /// CR 702.106a / CR 702.106f: Answer a secret pregame agenda prompt with all
    /// of the conspiracy's names at once, so nothing observable distinguishes a
    /// double agenda from a hidden agenda.
    ChooseSecretAgendaNames {
        names: Vec<String>,
    },
    /// CR 702.139a: Declare a companion during pre-game reveal (or decline).
    DeclareCompanion {
        /// An explicit reveal choice or an explicit decline. This cannot be
        /// optional: missing fields must reject rather than silently decline.
        choice: CompanionDeclaration,
    },
    /// CR 702.139a: Pay {3} to put companion into hand (special action, see rule 116.2g).
    CompanionToHand,
    /// CR 701.57a: Choose to cast discovered card or put it to hand.
    DiscoverChoice {
        choice: CastChoice,
    },
    /// CR 608.2g + CR 609.4b: Accept/decline a during-resolution PAID cast of a
    /// graveyard card (Quistis Trepe, Tinybones the Pickpocket). On accept the
    /// caster pays the card's real printed cost with any-type mana; on decline
    /// the card stays in the graveyard.
    GraveyardPaidCastChoice {
        choice: CastChoice,
    },
    /// CR 702.85a: Choose to cast the cascaded card without paying its mana cost.
    CascadeChoice {
        choice: CastChoice,
    },
    /// CR 702.60a: Choose to cast a revealed same-named ripple card for free.
    RippleChoice {
        choice: CastChoice,
    },
    /// CR 608.2g + CR 601.2: Pick one candidate to cast for free from an open
    /// `WaitingFor::CastOffer { FreeCastWindow }` (Invoke Calamity), or `None`
    /// to finish the window without casting (further) spells. Distinct from the
    /// binary `CastChoice` used by Cascade/Discover/Ripple because the player
    /// chooses *which* of several offered cards to cast, not merely whether to
    /// cast a single pre-selected one.
    FreeCastWindowChoice {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        selection: Option<crate::types::identifiers::ObjectId>,
    },
    /// CR 401.4: Choose top or bottom of library.
    ChooseTopOrBottom {
        top: bool,
    },
    /// CR 702.140c + CR 731.2a: As a mutating creature spell resolves with a
    /// legal target, the spell's controller chooses whether the spell is placed
    /// on top of or under the target creature. Resolved by
    /// `merge::handle_mutate_merge_choice`.
    ChooseMutateMergeSide {
        side: crate::game::merge::MergeSide,
    },
    /// CR 702.99a: As a Cipher spell resolves, the controller chooses a creature
    /// to encode the card on (`Some`) or declines (`None`, card → graveyard).
    /// Resolved by `cipher::handle_encode_choice`.
    CipherEncode {
        #[serde(default)]
        creature: Option<ObjectId>,
    },
    /// CR 704.5j: Choose which legendary permanent to keep.
    ChooseLegend {
        keep: ObjectId,
    },
    /// CR 310.11 + CR 704.5x: Choose which player becomes the
    /// battle's new protector when the SBA pauses with a `BattleProtectorChoice`.
    ChooseBattleProtector {
        protector: PlayerId,
    },
    /// CR 704.5u: Assign every offered creature to a sector, answering
    /// `WaitingFor::SectorAssignment`. The submission must name exactly the
    /// offered creature set; anything else is rejected with the prompt
    /// untouched.
    AssignSectors {
        assignments: Vec<SectorAssignment>,
    },
    /// CR 804.2 + CR 809.3b: Deploy Creatures — activate a creature's
    /// "{T}: Target teammate gains control of this creature. Activate only as
    /// a sorcery." ability in Emperor games.
    DeployCreature {
        creature: ObjectId,
        recipient: PlayerId,
    },
    /// Set auto-pass mode for the acting player (CR 117.4).
    SetAutoPass {
        mode: AutoPassRequest,
    },
    /// Cancel any active auto-pass for the acting player.
    CancelAutoPass,
    /// Replace the acting player's phase-stop preference list. Phase stops
    /// interrupt an `UntilTurnBoundary` auto-pass session and prevent the engine
    /// from auto-submitting empty blocker declarations during the named phases.
    /// Legal in any WaitingFor state — pure preference propagation.
    SetPhaseStops {
        stops: Vec<super::phase::PhaseStop>,
    },
    /// Set the acting player's standing priority-passing preference. Legal in
    /// every `WaitingFor` state and actor-scoped, like `SetPhaseStops`.
    ///
    /// A pick of `AutoPass` names the expiry boundary it was made against
    /// (`GameState::auto_pass_boundary` of the board the player chose on), and the
    /// engine takes it only while that boundary is still the seat's latest. A pick
    /// that crossed the start of its owner's turn, or the opening mulligans or
    /// begin-game abilities, on its way to the engine is dropped without effect,
    /// since the mode it would have started was due to end at that boundary. An
    /// `AutoPass` pick without a boundary is refused. The boundary means nothing for
    /// any other mode.
    SetPriorityPassingMode {
        mode: PriorityPassingMode,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        boundary: Option<u32>,
    },
    /// CR 117.3d: Update the acting player's standing priority-yield preferences —
    /// a pre-committed decision to pass priority while a class of triggered
    /// ability is on the stack. Legal in any WaitingFor state and routed to the
    /// acting player (not necessarily the priority-holder), mirroring
    /// `SetPhaseStops`. Pure preference propagation.
    SetPriorityYield {
        op: PriorityYieldOp,
    },
    /// CR 603.5: Update the acting player's stored "don't ask again" auto-choices
    /// for optional ("may") triggered abilities. Legal in any WaitingFor state and
    /// routed to the acting player (who may only mutate their own preferences),
    /// mirroring `SetPriorityYield`. Pure preference propagation.
    SetMayTriggerAutoChoice {
        op: MayTriggerAutoChoiceOp,
    },
    /// Un-card actions (Unglued/Unhinged/Unstable/Unfinity silver-border cards):
    /// opt in or out, perform a gesture from the Un-actions menu, or call
    /// "Gotcha!". Legal in any `WaitingFor` state and actor-scoped, like the
    /// preference actions — a gesture never changes game progression by itself.
    UnAction {
        action: super::un_actions::UnAction,
    },
    /// CR 603.3b: Update the acting player's saved trigger-ordering templates.
    /// Legal in any WaitingFor state and routed to the acting player (who may only
    /// mutate their own templates), mirroring `SetMayTriggerAutoChoice`. Pure
    /// preference propagation — no events, no `WaitingFor` transition.
    SetTriggerOrderTemplate {
        op: TriggerOrderTemplateOp,
    },
    /// CR 510.1c/d: Assign damage from an attacker to its blockers (and optionally
    /// the defending player/PW with trample, plus PW controller with trample-over-PW).
    AssignCombatDamage {
        #[serde(default)]
        mode: CombatDamageAssignmentMode,
        assignments: Vec<(ObjectId, u32)>,
        trample_damage: u32,
        /// CR 702.19c: Damage to PW controller when trample-over-PW spills past loyalty.
        #[serde(default)]
        controller_damage: u32,
    },
    /// CR 510.1d + CR 702.22k: Assign a blocking creature's combat damage,
    /// divided as the active player chooses, among the creatures it is blocking.
    /// Answers a `WaitingFor::AssignBlockerDamage` prompt. Each `(ObjectId, u32)`
    /// is `(attacker_being_blocked, damage)`; the amounts must sum to the
    /// blocker's combat power. Unlike `AssignCombatDamage`, there is no lethal,
    /// trample, or planeswalker dimension — a blocker only ever assigns to the
    /// attackers it blocks.
    AssignBlockerDamage {
        assignments: Vec<(ObjectId, u32)>,
    },
    /// CR 601.2d: Distribute N among targets at casting time.
    DistributeAmong {
        distribution: Vec<(TargetRef, u32)>,
    },
    /// CR 122.5 + CR 608.2d: Submit resolution-time counter-move distribution.
    ChooseCounterMoveDistribution {
        selections: Vec<CounterMoveChoice>,
    },
    /// CR 107.1c + CR 608.2d: Submit the resolution-time counter-removal
    /// selection (Rhys, the Evermore; Tetravus; Thrull Parasite). Answers a
    /// `WaitingFor::RemoveCountersChoice`. Removing zero is a legal election
    /// only when the effect lets the player choose how many to remove.
    ChooseCountersToRemove {
        response: CounterRemovalResponse,
    },
    /// CR 107.1c + CR 107.14: Submit the chosen amount for a
    /// `WaitingFor::PayAmountChoice` prompt ("pay any amount of {E}" and
    /// similar resource-choice patterns).
    SubmitPayAmount {
        amount: u32,
    },
    /// CR 115.7: Choose new target(s) for a spell or ability on the stack.
    /// One entry per addressed position of `WaitingFor::RetargetChoice`:
    /// `None` leaves that target unchanged with its announced incarnation
    /// (CR 115.7d: "leave any number of the targets unchanged, even if those
    /// targets would be illegal"); `Some(t)` chooses `t`. A bare target (the
    /// pre-nullable wire form) decodes as `Some`.
    RetargetSpell {
        new_targets: Vec<Option<TargetRef>>,
    },
    /// CR 701.48a: Learn — choose to rummage (discard a card, draw a card) or skip.
    LearnDecision {
        choice: LearnOption,
    },
    /// CR 101.4 + CR 701.21a: Select one permanent per type category to keep;
    /// the rest will be sacrificed. Each position corresponds to a category in
    /// `WaitingFor::CategoryChoice::categories`. `None` = no permanent of that type.
    SelectCategoryPermanents {
        choices: Vec<Option<ObjectId>>,
    },
    /// CR 107.1c + CR 701.21a: Answer to `WaitingFor::KeepWithinTotalPowerChoice`
    /// (Slaughter the Strong) — the subset of eligible creatures to keep. Every id
    /// must be in the prompt's `eligible` set and their combined power must not
    /// exceed `cap`; the rest are sacrificed.
    ChooseKeptCreatures {
        kept: Vec<ObjectId>,
    },
    /// CR 101.4 + CR 701.21a: Answer to an exact keeper-cardinality choice.
    /// Every object must be eligible and the submitted set must contain the
    /// required number of distinct objects (or every eligible object when the
    /// required number exceeds availability).
    ChooseKeptPermanents {
        kept: Vec<ObjectId>,
    },
    /// CR 107.1b + CR 601.2f: Choose the value of X for a spell or activated
    /// ability whose cost contains X. Chosen as part of determining total cost,
    /// before mana is paid.
    ChooseX {
        value: u32,
    },
    /// CR 107.4f + CR 601.2f: Caster submits their per-shard payment choice
    /// (mana or 2 life) for each Phyrexian shard in the spell's cost. The length
    /// of `choices` MUST equal `WaitingFor::PhyrexianPayment.shards.len()`.
    SubmitPhyrexianChoices {
        choices: Vec<ShardChoice>,
    },
    /// CR 605.3b: Answer the `WaitingFor::ChooseManaColor` prompt.
    /// Shape mirrors the prompt variant (`SingleColor` or `Combination`).
    /// `AnyCombination` prompts submit a `Combination` vector with one entry
    /// per produced mana unit.
    ///
    /// CR 605.3a: `count` (default 1) bulk-activates `count - 1` additional
    /// identical, choice-free mana sources (e.g. a player's other Treasures)
    /// with the same color in one round-trip — each is an independent mana
    /// ability that resolves before the next (CR 605.3c). Only honored for a
    /// `SingleColor` prompt answering a `ManaAbility` context; capped by the
    /// engine-computed `PendingManaAbility::batch_siblings`.
    ChooseManaColor {
        choice: super::game_state::ManaChoice,
        #[serde(default = "default_one")]
        count: u32,
    },
    /// CR 605.3a + CR 601.2h + CR 107.4e: Answer the
    /// `WaitingFor::PayManaAbilityMana` prompt by picking one of the legal
    /// per-hybrid-shard color vectors. `payment.len()` equals the number of
    /// hybrid shards in the ability's `Mana` sub-cost. The engine verifies
    /// the vector is present in the prompt's `options` before debiting.
    PayManaAbilityMana {
        payment: Vec<ManaType>,
    },
    /// CR 702.xxx: Prepare (Strixhaven) — at priority, cast a token copy of a
    /// prepared creature's face-`b` prepare-spell. The source creature must
    /// have `prepared.is_some()` and be controlled by the acting player.
    /// On cast, the source becomes unprepared (single-authority via
    /// `effects::prepare::unprepare_object`). Assign when WotC publishes SOS
    /// CR update.
    CastPreparedCopy {
        source: ObjectId,
    },
    /// Digital-only Specialize: pick the color specialization to apply.
    ChooseSpecializeColor {
        color: super::mana::ManaColor,
    },
    /// CR 702.xxx: Paradigm (Strixhaven) — accept the turn-based offer during
    /// `WaitingFor::CastOffer` (Paradigm), casting a token copy of the exiled
    /// source spell without paying its mana cost. The exiled source stays in
    /// exile. Assign when WotC publishes SOS CR update.
    CastParadigmCopy {
        source: ObjectId,
    },
    /// CR 702.xxx: Paradigm (Strixhaven) — decline the turn-based offer during
    /// `WaitingFor::CastOffer` (Paradigm). The exiled source stays in exile and
    /// may be offered again next turn. Assign when WotC publishes SOS CR
    /// update.
    PassParadigmOffer,
    /// Debug/remediation action — bypasses WaitingFor validation (like Concede).
    /// Gated on `GameState::debug_mode`. Rejected in multiplayer at both the
    /// WASM and server-core layers.
    Debug(DebugAction),
    /// Sandbox-only host action: grant a player permission to submit
    /// `GameAction::Debug(_)`. The host's seat (PlayerId(0)) cannot grant
    /// in a non-sandbox game (gated server-side on
    /// `format_config.allow_debug_actions`). Only the host can submit this
    /// (server-side check). Bypasses `WaitingFor` like Concede.
    GrantDebugPermission {
        player_id: PlayerId,
    },
    /// Sandbox-only host action: revoke a player's debug permission. The
    /// host cannot revoke their own permission (server-side check). Only
    /// the host can submit this.
    RevokeDebugPermission {
        player_id: PlayerId,
    },
    /// CR 104.3a: A player may concede the game at any time. That player leaves the game.
    /// CR 800.4a: When a player leaves a multiplayer game, all objects owned by that player
    /// leave the game and all spells/abilities controlled by that player cease to exist.
    ///
    /// Concede is always legal regardless of priority or `WaitingFor` state — the action
    /// handler bypasses the normal `(WaitingFor, GameAction)` match dispatch and delegates
    /// directly to `eliminate_player`. It is intentionally NOT included in
    /// `legal_actions()` enumeration; callers (UI, network layer) surface it directly.
    Concede {
        player_id: PlayerId,
    },
    /// CR 733.2a: the proposer (the loop's determinate winner, holding priority)
    /// declares the loop shortcut. `count` is the repeat count. `template` pins the
    /// per-iteration choices for a choice-bearing loop, and `Some` IS accepted and consumed: the
    /// declare handler binds `template.owner` to the engine-issued `offer.proposer` (CR 603.5 — a proposer may pin only
    /// their own choices) and, for a non-empty schema, requires
    /// `decision_template::{predictability_gate, validate_pins}` to pass before the pins drive the
    /// cycle; any failure rejects the declaration and hands back to manual play. That owner binding
    /// plus pin validation IS L2 (unconditionality by construction) enforced AT THE WIRE: an
    /// accepted template cannot carry a choice its proposer never pinned or was not entitled to
    /// pin, so the sequence the table accepts is the sequence that runs — which is why accepting
    /// `Some` costs the CR 733.2a argument nothing.
    ///
    /// The CURRENT FRONTEND always sends `null` (`LoopShortcutModal`, pinned by that modal's T2
    /// test) — that is a client-side policy, NOT this action's contract. Engine-side per-iteration
    /// pin CAPTURE is what remains outstanding, as part of the "Shortcut-system rules-correctness
    /// completion" follow-up in `.deferred-backlog.md`.
    DeclareShortcut {
        count: crate::analysis::decision_template::IterationCount,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        template: Option<crate::analysis::decision_template::DecisionTemplate>,
    },
    /// CR 733.2b/c: an opponent answers a proposed loop shortcut (accept, or name an
    /// earlier stopping point). Routed by the current `RespondToShortcut.player`.
    RespondToShortcut {
        response: crate::analysis::loop_check::ShortcutResponse,
    },
    /// CR 733.2a: the priority holder MAY decline the auto-offered loop shortcut
    /// ("the player with priority may suggest a shortcut" — suggesting is optional).
    /// Restores ordinary priority instead of forcing a proposal. Carries no payload
    /// (no template/count/response — it is the absence of a proposal).
    DeclineShortcut,
    /// CR 733.2a-c: the separate finite Chain-copy shortcut protocol. `epoch`
    /// is an actor-scoped, engine-issued capability; stale route/response
    /// submissions are rejected rather than applied to a later offer.
    PrecastCopyShortcut {
        epoch: u64,
        response: PrecastCopyShortcutResponse,
    },
    /// CR 116.2c: Special action — pay a continuous effect's printed termination
    /// cost to end it ("You may pay {W} to end this effect"). CR 116.1: special
    /// actions don't use the stack and can't be responded to.
    ///
    /// `group` names the continuous effect ONE resolution created (see
    /// [`crate::types::game_state::EndEffectPermission`]); it is a group key,
    /// NOT a `TransientContinuousEffect::id`.
    ///
    /// `source_name` and `cost` are engine-authored presentation values. Clients
    /// display them verbatim and echo them back; dispatch revalidates `group`
    /// against live state and never trusts either echoed value.
    ///
    /// Kept after the existing action variants so their derived
    /// `GameActionKind` ordering remains stable for deterministic replay.
    EndContinuousEffect {
        group: crate::types::game_state::EndEffectGroupId,
        source_name: String,
        cost: crate::types::mana::ManaCost,
    },
    /// Begins a Resolve All batch. `scope` selects whether this binds only the
    /// requester (`Own` — the player-facing button, resolves immediately) or
    /// opens the table-wide consent protocol (`Shared` — engine stack
    /// compression). See [`ResolveAllScope`].
    BeginResolveAll {
        max_resolutions: u32,
        /// `#[serde(default)]` migrates payloads written before the scope
        /// existed to `Own`, the weaker of the two authorities.
        #[serde(default)]
        scope: ResolveAllScope,
    },
    /// Answers the currently queued Resolve All consent prompt. `epoch` makes
    /// delayed transport submissions fail closed rather than answering a newer
    /// proposal.
    RespondResolveAllConsent {
        epoch: u64,
        decision: ResolveAllConsentDecision,
    },
    /// Withdraws a representative's prior Resolve All consent while the exact
    /// epoch remains active. This is intentionally available from Ready as
    /// well as while another representative is queued.
    RevokeResolveAllConsent {
        epoch: u64,
        representative: PlayerId,
    },
    /// CR 733.2a: report the acting player's loop-recording key in
    /// `LoopDetectionMode::Tournament`. Legal in any WaitingFor state and routed to
    /// the acting player, like the other preference actions. Last, so the derived
    /// `GameActionKind` ordering of the existing variants stays stable.
    SetLoopRecordingKey {
        key: LoopRecordingKey,
    },
    /// CR 608.2d: None declines a standing bid. The opening is mandatory.
    SubmitBid {
        amount: Option<u32>,
    },
}

/// One representative's explicit Resolve All decision.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(tag = "type", content = "data")]
pub enum ResolveAllConsentDecision {
    Grant,
    Decline,
}

/// CR 117.3d + CR 117.4: which priority representatives a Resolve All request
/// binds.
///
/// `Own` is the player-facing shortcut: a pre-commitment to pass the
/// REQUESTER'S OWN priority windows while the current stack cohort drains. One
/// player can never decide another's passes, so it asks nobody and cannot be
/// blocked by a seat that declines or (an AI seat) never answers. Every other
/// seat keeps its ordinary windows and its non-representative meaningful-action
/// protection in `stack_resolution_session_priority_decision`, so CR 117.4 still
/// requires their real passes before anything resolves.
///
/// `Shared` is the table-wide compression proposal: it asks every representative
/// for consent, and a unanimous grant makes them all representatives of one
/// session. That is strictly stronger than `Own` — a representative's windows
/// are passed WITHOUT the meaningful-action check — which is exactly what lets
/// the engine collapse a stack whose other players could still have acted. It
/// is opt-in for that reason.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default, Serialize, Deserialize)]
#[serde(tag = "type", content = "data")]
pub enum ResolveAllScope {
    /// Bind only the requester. The default so a payload written before this
    /// field existed cannot silently acquire table-wide authority.
    #[default]
    Own,
    Shared,
}

/// CR 117.3d: The mutation a `GameAction::SetPriorityYield` performs on the
/// acting player's standing priority-yield preferences. `Add` names a stack
/// source and scope; the engine resolves it into a concrete `YieldTarget` by
/// reading the identity latched on that source's trigger (CR 400.7), so the
/// frontend never constructs an incarnation or card id. `Remove` echoes a
/// stored `YieldTarget` verbatim; `ClearAll` drops every yield for the actor.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(tag = "type", content = "data")]
pub enum PriorityYieldOp {
    Add {
        source_id: ObjectId,
        scope: YieldScope,
    },
    Remove {
        target: YieldTarget,
    },
    ClearAll,
}

/// CR 616.1: a complete ordering and an optional branch are distinct decisions.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(tag = "type", content = "data")]
pub enum ReplacementAutoChoice {
    Order { order: Vec<usize> },
    Optional { index: usize },
}

/// CR 603.5: The mutation a `GameAction::SetMayTriggerAutoChoice` performs on the
/// acting player's stored "don't ask again" auto-choices for optional ("may")
/// triggers. `Remove` echoes a stored selector verbatim; `ClearAll` drops every stored
/// auto-choice belonging to the acting player.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(tag = "type", content = "data")]
pub enum MayTriggerAutoChoiceOp {
    Remove {
        selector: MayTriggerAutoChoiceSelector,
    },
    ClearAll,
}

/// CR 603.3b: The only public mutation of the acting player's saved
/// trigger-ordering preferences. A live `OrderTriggers` response is the sole
/// authority that records a preference; clients may only forget all of their
/// saved preferences.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(tag = "type", content = "data")]
pub enum TriggerOrderTemplateOp {
    ClearAll,
}

/// CR 701.48a: Learn choice — rummage a specific card, or skip entirely.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(tag = "type", content = "data")]
pub enum LearnOption {
    /// Discard the specified card, then draw one.
    Rummage { card_id: ObjectId },
    /// Decline to learn (skip).
    Skip,
}

/// Serde default for debug spawn `run_etb` flags: omitting the field means
/// "run the ETB pipeline", preserving the historical always-ETB behavior for
/// any payload that predates the toggle.
fn default_true() -> bool {
    true
}

/// Default and maximum debug-spawn batch sizes. The ceiling is deliberately
/// small relative to the server's 10,000-object snapshot ceiling: debug spawns
/// can still be multiplied by ordinary token replacement effects.
pub const MAX_DEBUG_CREATE_COUNT: u32 = 100;

/// Maximum amount for one sandbox `GainLife` / `LoseLife` debug action. A sanity
/// bound on the request, not the representability authority: it leaves about 2^11
/// headroom under `i32::MAX` for doubling replacements, but a stack of replacements
/// can still carry the result past `i32::MAX`. A life amount past `u32::MAX` lands on
/// `u32::MAX`, and a life total stops at the `i32` limit it moves toward.
pub const MAX_DEBUG_LIFE_AMOUNT: u32 = 1_000_000;

/// Maximum count for one sandbox `GivePlayerCounters` / `GiveEnergy` debug
/// action. A sanity bound on the request, not the representability
/// authority: count replacements can still carry the result past what the
/// engine represents. That result is never clamped: the checked
/// `Times` / `Plus` appliers and the checked settle step report it as an
/// unrepresentable player-resource change and the action is rejected unchanged.
pub const MAX_DEBUG_COUNTER_AMOUNT: u32 = 1_000_000;

/// Serde default for debug create counts: legacy payloads create one object.
fn default_debug_create_count() -> u32 {
    1
}

/// Whether a sandbox Create Card request materializes a printed card object or
/// a token with that card's printed characteristics.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
pub enum DebugCardCreationKind {
    #[default]
    Card,
    Token,
}

/// Direct game-state manipulation actions for debugging, testing, and remediation.
/// Bypasses `WaitingFor` validation — fires from any game state without disrupting
/// the current prompt, except the player-resource variants that
/// [`DebugAction::requires_settled_priority`] gates to a Priority window, and the
/// payload-dependent checks (`CreateCard { zone: Battlefield, run_etb: true }`,
/// `MoveToZone { simulate: true }`) that `preflight_debug_action` gates the same
/// way.
/// Gated on `GameState::debug_mode`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", content = "data")]
pub enum DebugAction {
    // ── Object Zone Manipulation ──────────────────────────────────────────
    /// Move an existing object to a different zone.
    /// When `simulate` is true, runs the full pipeline (triggers placed on stack, SBAs);
    /// a `Battlefield` destination also consults ETB replacements (enters tapped,
    /// enters with counters, "as enters" choices), like `CreateCard { run_etb: true }`;
    /// an object already on the battlefield, or a token that has left it (CR 111.8),
    /// is not put onto the battlefield, so no replacement is consulted and nothing
    /// enters; triggers and state-based actions are still checked, as for every
    /// simulated move.
    /// When false, raw placement with no replacements, triggers, or SBAs; a
    /// planeswalker or battle still arrives with its printed loyalty / defense
    /// counters (CR 306.5b + CR 306.5c, CR 310.4b + CR 310.4c).
    MoveToZone {
        object_id: ObjectId,
        to_zone: Zone,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        library_position: Option<LibraryPosition>,
        #[serde(default)]
        simulate: bool,
    },
    /// Create a new card object by name. Resolved against CardDatabase at the
    /// WASM layer; the engine returns InvalidAction if this reaches apply().
    ///
    /// `attach_to` is consulted only when `zone == Battlefield` and the card is
    /// an Aura/Equipment-style attachment. When set, the object's `attached_to`
    /// is populated before the ETB pipeline runs, so the SBA pass (CR 704.5n)
    /// sees a legal host instead of an orphan. Ignored for non-Battlefield zones.
    CreateCard {
        card_name: String,
        owner: PlayerId,
        zone: Zone,
        /// Number of card objects to create. The WASM card-database bridge
        /// currently supports one-at-a-time materialization only, because an
        /// entry can pause for a replacement or ETB choice.
        #[serde(default = "default_debug_create_count")]
        count: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        attach_to: Option<AttachTarget>,
        /// When `true`, route a `Battlefield` spawn through the real ETB pipeline
        /// (replacements → ETB triggers → SBAs). When `false`, place the card raw
        /// with no entry effects — mirrors `MoveToZone { simulate: false }`; a
        /// planeswalker or battle still arrives with its printed loyalty / defense
        /// counters (CR 306.5b + CR 306.5c, CR 310.4b + CR 310.4c). Only
        /// consulted for `zone == Battlefield`; ignored for other destinations.
        #[serde(default = "default_true")]
        run_etb: bool,
        /// Strip the Legendary supertype from the spawned card's copiable
        /// characteristics. This sandbox-only override is applied before an
        /// optional battlefield entry so legend-rule SBAs see the requested
        /// characteristics.
        #[serde(default)]
        nonlegendary: bool,
        /// A token retains the card's printed copiable characteristics and
        /// artwork while obeying token zone behavior once it leaves the
        /// battlefield.
        #[serde(default)]
        creation_kind: DebugCardCreationKind,
    },
    /// Remove an object from the game entirely.
    RemoveObject { object_id: ObjectId },
    /// CR 701.21: Sacrifice a permanent — route through the single sacrifice
    /// authority so the replacement pipeline and dies/leaves-the-battlefield
    /// triggers fire. Distinct from `RemoveObject`, which deletes the object
    /// outright with no triggers. The sacrificing player is the permanent's
    /// controller.
    Sacrifice { object_id: ObjectId },
    /// Draw N cards using the real draw pipeline (CR 121.1).
    /// Routes through replacement effects and emits CardDrawn events.
    DrawCards { player_id: PlayerId, count: u32 },
    /// Mill N cards from library to graveyard.
    Mill { player_id: PlayerId, count: u32 },
    /// CR 701.20a: Reveal the top N card(s) of a player's library using the real
    /// `Effect::RevealTop` resolver — marks them revealed and emits
    /// `CardsRevealed` without moving the cards (CR 701.20b).
    Reveal { player_id: PlayerId, count: u32 },
    /// Shuffle a player's library.
    ShuffleLibrary { player_id: PlayerId },
    /// Start a proliferate choice for a player using the real proliferate
    /// resolver (CR 701.34a).
    Proliferate { player_id: PlayerId },

    // ── Object Property Manipulation ──────────────────────────────────────
    /// Overwrite base power/toughness (layer 7a input). Marks layers dirty.
    SetBasePowerToughness {
        object_id: ObjectId,
        power: Option<i32>,
        toughness: Option<i32>,
    },
    /// Modify counters: positive delta adds, negative removes (clamped at 0).
    /// Bypasses replacement effects.
    ModifyCounters {
        object_id: ObjectId,
        counter_type: CounterType,
        delta: i32,
    },
    /// Tap or untap an object.
    SetTapped { object_id: ObjectId, tapped: bool },
    /// CR 723.3a: Give or remove the "prepared" designation on an object so a
    /// preparation card's prepare spell can be cast for testing. Routes through
    /// the `game::effects::prepare` single authority, so setting `prepared`
    /// no-ops on objects without a prepare-spell face and emits the
    /// `BecamePrepared` / `BecameUnprepared` events.
    SetPrepared { object_id: ObjectId, prepared: bool },
    /// Change an object's controller. Marks layers dirty.
    SetController {
        object_id: ObjectId,
        controller: PlayerId,
    },
    /// Set summoning sickness flag directly.
    SetSummoningSickness { object_id: ObjectId, sick: bool },
    /// Transform a DFC, flip a flip-card, or turn face-down/up.
    SetFaceState {
        object_id: ObjectId,
        face_down: Option<bool>,
        transformed: Option<bool>,
        flipped: Option<bool>,
    },
    /// Attach an object (equipment/aura) to a target permanent or player.
    /// CR 301.5 / CR 303.4f: Equipment hosts must be `Object`; player-attachable
    /// Auras (Curse cycle, Faith's Fetters-class) use `Player`. The handler
    /// dispatches to `attach_to` vs `attach_to_player` accordingly.
    Attach {
        object_id: ObjectId,
        target: AttachTarget,
    },
    /// Detach an object from whatever it's attached to.
    Detach { object_id: ObjectId },
    /// Grant a keyword to an object (added to runtime keywords list).
    GrantKeyword {
        object_id: ObjectId,
        keyword: Keyword,
    },
    /// Remove a keyword from an object's runtime keywords list.
    RemoveKeyword {
        object_id: ObjectId,
        keyword: Keyword,
    },

    // ── Player State Manipulation ─────────────────────────────────────────
    /// Set a player's life total directly.
    SetLife { player_id: PlayerId, life: i32 },
    /// Gain life through the real CR 119.3 life-gain event (replacements, can't-gain statics, life-gain triggers apply).
    /// Requires a Priority window, so an open prompt (e.g. a CR 616.1 replacement choice) keeps its owner.
    GainLife { player_id: PlayerId, amount: u32 },
    /// Lose life through the real CR 119.3 life-loss event.
    /// Requires a Priority window, like `GainLife`.
    LoseLife { player_id: PlayerId, amount: u32 },
    /// Modify a non-energy player counter. Positive delta adds, negative removes.
    ModifyPlayerCounters {
        player_id: PlayerId,
        counter_kind: PlayerCounterKind,
        delta: i32,
    },
    /// Modify energy counters, which are stored separately from `PlayerCounterKind`.
    ModifyEnergy { player_id: PlayerId, delta: i32 },
    /// CR 122.1: Give a non-energy player counter through the real counter-placement
    /// event, so can't effects, count replacements (scoped by the requesting seat, the
    /// player who puts them), CR 616.1 ordering, counter triggers and state-based
    /// actions apply. Requires a Priority window, like `GainLife`.
    GivePlayerCounters {
        player_id: PlayerId,
        counter_kind: PlayerCounterKind,
        count: u32,
    },
    /// CR 107.14 + CR 122.1: Give energy counters through the real counter-placement
    /// event. Requires a Priority window, like `GainLife`.
    GiveEnergy { player_id: PlayerId, count: u32 },
    /// Add mana to a player's pool (mixed types in one action).
    AddMana {
        player_id: PlayerId,
        mana: Vec<ManaType>,
    },
    /// Toggle "infinite mana" for a player (debug-only). While `enabled`, the
    /// engine keeps the player's mana pool topped up after every action and
    /// suppresses the end-of-step empty (CR 500.5) for that player, so any cost
    /// is payable. Setting `enabled = false` clears the toggle; the pool then
    /// empties normally on the next step transition. Off by default.
    SetInfiniteMana { player_id: PlayerId, enabled: bool },

    // ── Game Flow ─────────────────────────────────────────────────────────
    /// Advance or rewind to a specific phase/step.
    SetPhase {
        phase: Phase,
        active_player: PlayerId,
    },
    /// Explicitly run state-based actions. Use after a batch of raw mutations.
    RunStateBasedActions,
    /// Create a token on the battlefield, either from a catalog preset or
    /// explicit custom characteristics.
    ///
    /// `enter_with_counters` is plumbed straight through to
    /// `TokenSpec::enter_with_counters` and travels the same replacement
    /// pipeline as engine-driven token creation, so debug spawns of bodies
    /// that need counters to survive (0/0 creature tokens, Hangarback /
    /// Hydra shapes) can produce viable objects without the FE inferring
    /// rules state. See `ProposedEvent::CreateToken` and
    /// `TokenSpec::enter_with_counters` — same semantics, real pipeline.
    /// CR 122.6a (counters placed at ETB), CR 614.1 (replacement window),
    /// CR 704.5f (0-toughness SBA — why this field exists).
    ///
    /// When `run_etb` is `true`, the created token's ETB triggers are placed on
    /// the stack and SBAs run; when `false`, the token is still created (with its
    /// replacement-window counters) but its "when ~ enters" triggers and the SBA
    /// pass are skipped — mirrors `MoveToZone { simulate: false }`.
    CreateToken {
        request: DebugTokenRequest,
        /// Number of tokens proposed in one creation event. This intentionally
        /// reaches the normal replacement pipeline as one batch.
        #[serde(default = "default_debug_create_count")]
        count: u32,
        #[serde(default = "default_true")]
        run_etb: bool,
    },
    /// Create a token copy of an existing object using the real copy-token
    /// resolver (CR 707.2).
    CreateTokenCopy {
        source_id: ObjectId,
        owner: PlayerId,
        /// Number of token copies created by the normal copy-token resolver.
        #[serde(default = "default_debug_create_count")]
        count: u32,
        /// Apply the existing `RemoveSupertype(Legendary)` copy modification
        /// while synthesizing the token.
        #[serde(default)]
        nonlegendary: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "data")]
pub enum DebugTokenRequest {
    Preset {
        preset_id: String,
        owner: PlayerId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        power_override: Option<i32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        toughness_override: Option<i32>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        enter_with_counters: Vec<(CounterType, u32)>,
    },
    Custom {
        owner: PlayerId,
        characteristics: super::proposed_event::TokenCharacteristics,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        enter_with_counters: Vec<(CounterType, u32)>,
    },
}

impl DebugTokenRequest {
    pub fn owner(&self) -> PlayerId {
        match self {
            Self::Preset { owner, .. } | Self::Custom { owner, .. } => *owner,
        }
    }

    pub fn enter_with_counters(&self) -> &[(CounterType, u32)] {
        match self {
            Self::Preset {
                enter_with_counters,
                ..
            }
            | Self::Custom {
                enter_with_counters,
                ..
            } => enter_with_counters,
        }
    }
}

impl DebugAction {
    /// A zero-count create request is an authorized, state-preserving no-op.
    /// The action boundary recognizes it before lifecycle/finalization work so
    /// UI count controls can submit zero without invalidating replays.
    pub fn is_zero_count_create(&self) -> bool {
        matches!(
            self,
            Self::CreateCard { count: 0, .. }
                | Self::CreateToken { count: 0, .. }
                | Self::CreateTokenCopy { count: 0, .. }
        )
    }

    /// Rejects hostile or accidental debug spawn batches before they allocate
    /// objects. Zero is legal and is handled as a no-op by the action boundary.
    pub fn validate_create_count(&self) -> Result<(), String> {
        let count = match self {
            Self::CreateCard { count, .. }
            | Self::CreateToken { count, .. }
            | Self::CreateTokenCopy { count, .. } => *count,
            _ => return Ok(()),
        };
        if count > MAX_DEBUG_CREATE_COUNT {
            return Err(format!(
                "Debug create count {count} exceeds the maximum {MAX_DEBUG_CREATE_COUNT}"
            ));
        }
        Ok(())
    }

    /// Whether this debug action is a real player-resource event whose
    /// replacements can park a CR 616.1 ordering choice, so it is admitted only
    /// at a settled Priority boundary. Both payload-dependent checks
    /// (`CreateCard`'s battlefield-ETB entry and `MoveToZone`'s simulated
    /// processing) live in `preflight_debug_action`.
    pub fn requires_settled_priority(&self) -> bool {
        match self {
            Self::GainLife { .. }
            | Self::LoseLife { .. }
            | Self::GivePlayerCounters { .. }
            | Self::GiveEnergy { .. } => true,
            Self::MoveToZone { .. }
            | Self::CreateCard { .. }
            | Self::RemoveObject { .. }
            | Self::Sacrifice { .. }
            | Self::DrawCards { .. }
            | Self::Mill { .. }
            | Self::Reveal { .. }
            | Self::ShuffleLibrary { .. }
            | Self::Proliferate { .. }
            | Self::SetBasePowerToughness { .. }
            | Self::ModifyCounters { .. }
            | Self::SetTapped { .. }
            | Self::SetPrepared { .. }
            | Self::SetController { .. }
            | Self::SetSummoningSickness { .. }
            | Self::SetFaceState { .. }
            | Self::Attach { .. }
            | Self::Detach { .. }
            | Self::GrantKeyword { .. }
            | Self::RemoveKeyword { .. }
            | Self::SetLife { .. }
            | Self::ModifyPlayerCounters { .. }
            | Self::ModifyEnergy { .. }
            | Self::AddMana { .. }
            | Self::SetInfiniteMana { .. }
            | Self::SetPhase { .. }
            | Self::RunStateBasedActions
            | Self::CreateToken { .. }
            | Self::CreateTokenCopy { .. } => false,
        }
    }

    /// Rejects sandbox life-change amounts above `MAX_DEBUG_LIFE_AMOUNT` and
    /// player-counter/energy gain counts above `MAX_DEBUG_COUNTER_AMOUNT` before
    /// any state change (no silent wrap or clamp).
    pub fn validate_player_resource_amount(&self) -> Result<(), String> {
        match self {
            Self::GainLife { amount, .. } | Self::LoseLife { amount, .. } => {
                if *amount > MAX_DEBUG_LIFE_AMOUNT {
                    return Err(format!(
                        "Debug life change amount {amount} exceeds the maximum {MAX_DEBUG_LIFE_AMOUNT}"
                    ));
                }
                Ok(())
            }
            Self::GivePlayerCounters { count, .. } | Self::GiveEnergy { count, .. } => {
                if *count > MAX_DEBUG_COUNTER_AMOUNT {
                    return Err(format!(
                        "Debug counter gain count {count} exceeds the maximum {MAX_DEBUG_COUNTER_AMOUNT}"
                    ));
                }
                Ok(())
            }
            Self::MoveToZone { .. }
            | Self::CreateCard { .. }
            | Self::RemoveObject { .. }
            | Self::Sacrifice { .. }
            | Self::DrawCards { .. }
            | Self::Mill { .. }
            | Self::Reveal { .. }
            | Self::ShuffleLibrary { .. }
            | Self::Proliferate { .. }
            | Self::SetBasePowerToughness { .. }
            | Self::ModifyCounters { .. }
            | Self::SetTapped { .. }
            | Self::SetPrepared { .. }
            | Self::SetController { .. }
            | Self::SetSummoningSickness { .. }
            | Self::SetFaceState { .. }
            | Self::Attach { .. }
            | Self::Detach { .. }
            | Self::GrantKeyword { .. }
            | Self::RemoveKeyword { .. }
            | Self::SetLife { .. }
            | Self::ModifyPlayerCounters { .. }
            | Self::ModifyEnergy { .. }
            | Self::AddMana { .. }
            | Self::SetInfiniteMana { .. }
            | Self::SetPhase { .. }
            | Self::RunStateBasedActions
            | Self::CreateToken { .. }
            | Self::CreateTokenCopy { .. } => Ok(()),
        }
    }

    /// Human-readable description of this debug action, used by the sandbox
    /// audit log so all players see what an authorized debugger did. Engine
    /// owns the wording so the FE remains a pure display layer.
    pub fn describe(&self, state: &super::game_state::GameState) -> String {
        let obj = |id: ObjectId| -> String {
            state
                .objects
                .get(&id)
                .map(|o| o.name.clone())
                .or_else(|| state.lki_cache.get(&id).map(|l| l.name.clone()))
                .unwrap_or_else(|| format!("#{}", id.0))
        };
        let player_label = |id: PlayerId| -> String {
            state
                .log_player_names
                .get(id.0 as usize)
                .filter(|n| !n.is_empty())
                .cloned()
                .unwrap_or_else(|| format!("Player {}", id.0 + 1))
        };
        match self {
            DebugAction::MoveToZone {
                object_id,
                to_zone,
                library_position,
                ..
            } => {
                let position = match (to_zone, library_position) {
                    (Zone::Library, Some(LibraryPosition::Top)) => " top".to_string(),
                    (Zone::Library, Some(LibraryPosition::Bottom)) => " bottom".to_string(),
                    (Zone::Library, Some(LibraryPosition::NthFromTop { n })) => {
                        format!(" {} from top", n)
                    }
                    _ => String::new(),
                };
                format!(
                    "MoveToZone ({} → {:?}{})",
                    obj(*object_id),
                    to_zone,
                    position
                )
            }
            DebugAction::CreateCard {
                card_name,
                owner,
                zone,
                count,
                attach_to,
                run_etb,
                nonlegendary,
                creation_kind,
            } => {
                let attach_suffix = match attach_to {
                    Some(AttachTarget::Object(id)) => format!(" attached to {}", obj(*id)),
                    Some(AttachTarget::Player(pid)) => {
                        format!(" attached to {}", player_label(*pid))
                    }
                    None => String::new(),
                };
                let etb_suffix = if *run_etb { "" } else { " (no ETB)" };
                let nonlegendary_suffix = if *nonlegendary { " (nonlegendary)" } else { "" };
                let token_suffix = match creation_kind {
                    DebugCardCreationKind::Card => "",
                    DebugCardCreationKind::Token => " (token)",
                };
                format!(
                    "CreateCard ({} ×{} for {} in {:?}{}{}{}{})",
                    card_name,
                    count,
                    player_label(*owner),
                    zone,
                    attach_suffix,
                    etb_suffix,
                    nonlegendary_suffix,
                    token_suffix,
                )
            }
            DebugAction::RemoveObject { object_id } => {
                format!("RemoveObject ({})", obj(*object_id))
            }
            DebugAction::Sacrifice { object_id } => {
                format!("Sacrifice ({})", obj(*object_id))
            }
            DebugAction::Reveal { player_id, count } => {
                format!("Reveal (top {} of {})", count, player_label(*player_id))
            }
            DebugAction::DrawCards { player_id, count } => {
                format!("DrawCards ({} draws {})", player_label(*player_id), count)
            }
            DebugAction::Mill { player_id, count } => {
                format!("Mill ({} mills {})", player_label(*player_id), count)
            }
            DebugAction::ShuffleLibrary { player_id } => {
                format!("ShuffleLibrary ({})", player_label(*player_id))
            }
            DebugAction::Proliferate { player_id } => {
                format!("Proliferate ({})", player_label(*player_id))
            }
            DebugAction::SetBasePowerToughness {
                object_id,
                power,
                toughness,
            } => format!(
                "SetBasePowerToughness ({} → {:?}/{:?})",
                obj(*object_id),
                power,
                toughness
            ),
            DebugAction::ModifyCounters {
                object_id,
                counter_type,
                delta,
            } => format!(
                "ModifyCounters ({:+} {:?} counters on {})",
                delta,
                counter_type,
                obj(*object_id)
            ),
            DebugAction::ModifyPlayerCounters {
                player_id,
                counter_kind,
                delta,
            } => format!(
                "ModifyPlayerCounters ({:+} {} counters on {})",
                delta,
                counter_kind,
                player_label(*player_id)
            ),
            DebugAction::ModifyEnergy { player_id, delta } => format!(
                "ModifyEnergy ({:+} energy on {})",
                delta,
                player_label(*player_id)
            ),
            DebugAction::SetTapped { object_id, tapped } => format!(
                "SetTapped ({} → {})",
                obj(*object_id),
                if *tapped { "tapped" } else { "untapped" }
            ),
            DebugAction::SetPrepared {
                object_id,
                prepared,
            } => format!(
                "SetPrepared ({} → {})",
                obj(*object_id),
                if *prepared { "prepared" } else { "unprepared" }
            ),
            DebugAction::SetController {
                object_id,
                controller,
            } => format!(
                "SetController ({} → {})",
                obj(*object_id),
                player_label(*controller)
            ),
            DebugAction::SetSummoningSickness { object_id, sick } => format!(
                "SetSummoningSickness ({} → {})",
                obj(*object_id),
                if *sick { "sick" } else { "not sick" }
            ),
            DebugAction::SetFaceState {
                object_id,
                face_down,
                transformed,
                flipped,
            } => format!(
                "SetFaceState ({}, face_down={:?}, transformed={:?}, flipped={:?})",
                obj(*object_id),
                face_down,
                transformed,
                flipped
            ),
            DebugAction::Attach { object_id, target } => {
                let target_label = match target {
                    AttachTarget::Object(id) => obj(*id),
                    AttachTarget::Player(pid) => player_label(*pid),
                };
                format!("Attach ({} → {})", obj(*object_id), target_label)
            }
            DebugAction::Detach { object_id } => format!("Detach ({})", obj(*object_id)),
            DebugAction::GrantKeyword { object_id, keyword } => {
                format!("GrantKeyword ({} gains {:?})", obj(*object_id), keyword)
            }
            DebugAction::RemoveKeyword { object_id, keyword } => {
                format!("RemoveKeyword ({} loses {:?})", obj(*object_id), keyword)
            }
            DebugAction::SetLife { player_id, life } => {
                format!("SetLife ({} → {})", player_label(*player_id), life)
            }
            DebugAction::GainLife { player_id, amount } => {
                format!("GainLife ({} gains {})", player_label(*player_id), amount)
            }
            DebugAction::LoseLife { player_id, amount } => {
                format!("LoseLife ({} loses {})", player_label(*player_id), amount)
            }
            DebugAction::GivePlayerCounters {
                player_id,
                counter_kind,
                count,
            } => format!(
                "GivePlayerCounters ({} gets {} {} counters)",
                player_label(*player_id),
                count,
                counter_kind
            ),
            DebugAction::GiveEnergy { player_id, count } => format!(
                "GiveEnergy ({} gets {} energy)",
                player_label(*player_id),
                count
            ),
            DebugAction::AddMana { player_id, mana } => {
                format!("AddMana ({} gains {:?})", player_label(*player_id), mana)
            }
            DebugAction::SetInfiniteMana { player_id, enabled } => format!(
                "SetInfiniteMana ({} {})",
                player_label(*player_id),
                if *enabled { "on" } else { "off" }
            ),
            DebugAction::SetPhase {
                phase,
                active_player,
            } => format!(
                "SetPhase ({:?} for {})",
                phase,
                player_label(*active_player)
            ),
            DebugAction::RunStateBasedActions => "RunStateBasedActions".to_string(),
            DebugAction::CreateToken {
                request,
                count,
                run_etb,
            } => {
                let counters = if request.enter_with_counters().is_empty() {
                    String::new()
                } else {
                    let parts: Vec<String> = request
                        .enter_with_counters()
                        .iter()
                        .map(|(ct, n)| format!("{n} {}", ct.as_str()))
                        .collect();
                    format!(" with {}", parts.join(", "))
                };
                let etb_suffix = if *run_etb { "" } else { " (no ETB)" };
                let token_label = match request {
                    DebugTokenRequest::Preset {
                        preset_id,
                        power_override,
                        toughness_override,
                        ..
                    } => {
                        if let (Some(power), Some(toughness)) = (power_override, toughness_override)
                        {
                            format!("{preset_id} {power}/{toughness}")
                        } else {
                            preset_id.clone()
                        }
                    }
                    DebugTokenRequest::Custom {
                        characteristics, ..
                    } => characteristics.display_name.clone(),
                };
                format!(
                    "CreateToken ({} ×{} for {}{}{})",
                    token_label,
                    count,
                    player_label(request.owner()),
                    counters,
                    etb_suffix
                )
            }
            DebugAction::CreateTokenCopy {
                source_id,
                owner,
                count,
                nonlegendary,
            } => format!(
                "CreateTokenCopy ({} ×{} for {}{})",
                obj(*source_id),
                count,
                player_label(*owner),
                if *nonlegendary { " (nonlegendary)" } else { "" },
            ),
        }
    }
}

fn default_turn_face_up_x() -> Option<u32> {
    Some(0)
}

/// Serde default for `GameAction::ChooseManaColor::count` — a single activation
/// when the field is absent (every pre-batch client/serialized action).
fn default_one() -> u32 {
    1
}

/// One object an action names, as [`ObjectRefs::for_each_object_ref_mut`] yields it.
pub(crate) enum ObjectRefMut<'a> {
    /// The incarnation pinned for the named object, yielded before that object's `Id`.
    Incarnation(ObjectId, &'a mut u64),
    Id(&'a mut ObjectId),
}

/// The object-naming authority: every object an action names, in payload order. Destructuring
/// is exhaustive, so a new variant or field fails to compile until classified; a field bound `_`
/// names no object.
pub(crate) trait ObjectRefs {
    fn for_each_object_ref_mut(&mut self, f: &mut impl FnMut(ObjectRefMut<'_>));
}

impl<T: ObjectRefs> ObjectRefs for Option<T> {
    fn for_each_object_ref_mut(&mut self, f: &mut impl FnMut(ObjectRefMut<'_>)) {
        if let Some(value) = self {
            value.for_each_object_ref_mut(f);
        }
    }
}

impl<T: ObjectRefs> ObjectRefs for Vec<T> {
    fn for_each_object_ref_mut(&mut self, f: &mut impl FnMut(ObjectRefMut<'_>)) {
        for value in self {
            value.for_each_object_ref_mut(f);
        }
    }
}

impl<T: ObjectRefs> ObjectRefs for Box<T> {
    fn for_each_object_ref_mut(&mut self, f: &mut impl FnMut(ObjectRefMut<'_>)) {
        self.as_mut().for_each_object_ref_mut(f);
    }
}

impl ObjectRefs for ObjectId {
    fn for_each_object_ref_mut(&mut self, f: &mut impl FnMut(ObjectRefMut<'_>)) {
        f(ObjectRefMut::Id(self));
    }
}

impl ObjectRefs for ObjectIncarnationRef {
    fn for_each_object_ref_mut(&mut self, f: &mut impl FnMut(ObjectRefMut<'_>)) {
        let ObjectIncarnationRef {
            object_id,
            incarnation,
        } = self;
        f(ObjectRefMut::Incarnation(*object_id, incarnation));
        f(ObjectRefMut::Id(object_id));
    }
}

impl ObjectRefs for GameAction {
    fn for_each_object_ref_mut(&mut self, f: &mut impl FnMut(ObjectRefMut<'_>)) {
        match self {
            Self::ChooseMeldPair {
                source_id,
                partner_id,
            } => {
                source_id.for_each_object_ref_mut(f);
                partner_id.for_each_object_ref_mut(f);
            }
            Self::ChooseEntryAttackTarget { target } => {
                target.for_each_object_ref_mut(f);
            }
            Self::PlayLand {
                object_id,
                card_id: _,
            }
            | Self::Foretell {
                object_id,
                card_id: _,
            }
            | Self::ChooseUntap {
                object_id,
                untap: _,
            }
            | Self::UntapLandForMana { object_id }
            | Self::Transform { object_id }
            | Self::PlayFaceDown {
                object_id,
                card_id: _,
            }
            | Self::TurnFaceUp { object_id, x: _ }
            | Self::CastSpellAsMiracle {
                object_id,
                card_id: _,
                payment_mode: _,
            }
            | Self::CastSpellAsMadness {
                object_id,
                card_id: _,
                payment_mode: _,
            }
            | Self::UnlockRoomDoor { object_id, door: _ }
            | Self::ChooseRoomDoor {
                object_id,
                op: _,
                door: _,
            }
            | Self::TapForConvoke {
                object_id,
                mana_type: _,
            } => {
                object_id.for_each_object_ref_mut(f);
            }
            Self::CastSpell {
                object_id,
                card_id: _,
                targets,
                payment_mode: _,
            } => {
                object_id.for_each_object_ref_mut(f);
                targets.for_each_object_ref_mut(f);
            }
            Self::ActivateAbility {
                source_id,
                ability_index: _,
                payment_mode: _,
            } => {
                source_id.for_each_object_ref_mut(f);
            }
            Self::DeclareAttackers { attacks, bands } => {
                for (attacker, target) in attacks {
                    attacker.for_each_object_ref_mut(f);
                    target.for_each_object_ref_mut(f);
                }
                bands.for_each_object_ref_mut(f);
            }
            Self::DeclareBlockers { assignments } => {
                for (blocker, attacker) in assignments {
                    blocker.for_each_object_ref_mut(f);
                    attacker.for_each_object_ref_mut(f);
                }
            }
            Self::ChooseEnlist { target } => {
                target.for_each_object_ref_mut(f);
            }
            Self::MulliganDecision { choice } => {
                choice.for_each_object_ref_mut(f);
            }
            Self::ReorderHand { order } => {
                order.for_each_object_ref_mut(f);
            }
            Self::TapLandForMana {
                selection,
                payment_mode: _,
            }
            | Self::ActivateManaSource { selection } => {
                selection.for_each_object_ref_mut(f);
            }
            Self::ArrangeLibraryTop { arrangements } => {
                arrangements.for_each_object_ref_mut(f);
            }
            Self::SelectCards { cards } => {
                cards.for_each_object_ref_mut(f);
            }
            Self::ChooseRemoveCounterCostDistribution { distribution } => {
                distribution.for_each_object_ref_mut(f);
            }
            Self::ChooseOutsideGameCards { selections } => {
                selections.for_each_object_ref_mut(f);
            }
            Self::SelectTargets { targets } => {
                targets.for_each_object_ref_mut(f);
            }
            Self::ChooseTarget { target } => {
                target.for_each_object_ref_mut(f);
            }
            Self::Equip {
                equipment_id,
                target_id,
            } => {
                equipment_id.for_each_object_ref_mut(f);
                target_id.for_each_object_ref_mut(f);
            }
            Self::CrewVehicle {
                vehicle_id,
                creature_ids,
            } => {
                vehicle_id.for_each_object_ref_mut(f);
                creature_ids.for_each_object_ref_mut(f);
            }
            Self::ActivateStation {
                spacecraft_id,
                creature_id,
            } => {
                spacecraft_id.for_each_object_ref_mut(f);
                creature_id.for_each_object_ref_mut(f);
            }
            Self::SaddleMount {
                mount_id,
                creature_ids,
            } => {
                mount_id.for_each_object_ref_mut(f);
                creature_ids.for_each_object_ref_mut(f);
            }
            Self::SubmitPilePartition { pile_a } => {
                pile_a.for_each_object_ref_mut(f);
            }
            Self::ChooseDamageSource { source }
            | Self::CastPreparedCopy { source }
            | Self::CastParadigmCopy { source } => {
                source.for_each_object_ref_mut(f);
            }
            Self::ActivateNinjutsu {
                ninjutsu_object_id,
                creature_to_return,
            } => {
                ninjutsu_object_id.for_each_object_ref_mut(f);
                creature_to_return.for_each_object_ref_mut(f);
            }
            Self::CastSpellAsSneak {
                hand_object,
                card_id: _,
                creature_to_return,
                payment_mode: _,
            }
            | Self::CastSpellAsWebSlinging {
                hand_object,
                card_id: _,
                creature_to_return,
                payment_mode: _,
            } => {
                hand_object.for_each_object_ref_mut(f);
                creature_to_return.for_each_object_ref_mut(f);
            }
            Self::CastSpellForFree {
                object_id,
                card_id: _,
                source_id,
                payment_mode: _,
            } => {
                object_id.for_each_object_ref_mut(f);
                source_id.for_each_object_ref_mut(f);
            }
            Self::RespondToSpliceOffer { card } => {
                card.for_each_object_ref_mut(f);
            }
            Self::ChooseRingBearer { target } => {
                target.for_each_object_ref_mut(f);
            }
            Self::ChoosePair { partner } => {
                partner.for_each_object_ref_mut(f);
            }
            Self::HarmonizeTap { creature_id } => {
                creature_id.for_each_object_ref_mut(f);
            }
            Self::FreeCastWindowChoice { selection } => {
                selection.for_each_object_ref_mut(f);
            }
            Self::CipherEncode { creature } => {
                creature.for_each_object_ref_mut(f);
            }
            Self::ChooseLegend { keep } => {
                keep.for_each_object_ref_mut(f);
            }
            Self::AssignSectors { assignments } => {
                for assignment in assignments {
                    assignment.creature.for_each_object_ref_mut(f);
                }
            }
            Self::DeployCreature { creature, .. } => {
                creature.for_each_object_ref_mut(f);
            }
            Self::SetPriorityYield { op } => {
                op.for_each_object_ref_mut(f);
            }
            Self::SetMayTriggerAutoChoice { op } => {
                op.for_each_object_ref_mut(f);
            }
            Self::UnAction { action } => {
                action.for_each_object_ref_mut(f);
            }
            Self::AssignCombatDamage {
                mode: _,
                assignments,
                trample_damage: _,
                controller_damage: _,
            }
            | Self::AssignBlockerDamage { assignments } => {
                for (object_id, _) in assignments {
                    object_id.for_each_object_ref_mut(f);
                }
            }
            Self::DistributeAmong { distribution } => {
                for (target, _) in distribution {
                    target.for_each_object_ref_mut(f);
                }
            }
            Self::ChooseCounterMoveDistribution { selections } => {
                selections.for_each_object_ref_mut(f);
            }
            Self::ChooseCountersToRemove { response } => {
                response.for_each_object_ref_mut(f);
            }
            Self::RetargetSpell { new_targets } => {
                new_targets.for_each_object_ref_mut(f);
            }
            Self::LearnDecision { choice } => {
                choice.for_each_object_ref_mut(f);
            }
            Self::SelectCategoryPermanents { choices } => {
                choices.for_each_object_ref_mut(f);
            }
            Self::ChooseKeptCreatures { kept } | Self::ChooseKeptPermanents { kept } => {
                kept.for_each_object_ref_mut(f);
            }
            Self::Debug(v0) => {
                v0.for_each_object_ref_mut(f);
            }
            Self::DeclareShortcut { count: _, template } => {
                template.for_each_object_ref_mut(f);
            }
            Self::PassPriority
            | Self::ChooseExert { exert: _ }
            | Self::ChooseClashOpponent { opponent: _ }
            | Self::ChooseZoneOpponentChooser { opponent: _ }
            | Self::ChoosePileOpponent { opponent: _ }
            | Self::ChooseAnnouncingOpponent { opponent: _ }
            | Self::ChooseGiftRecipient { opponent: _ }
            | Self::ChooseAssistPlayer { player: _ }
            | Self::CommitAssistPayment { generic: _ }
            | Self::BackToManaPayment
            | Self::SpendPoolMana { pip_id: _ }
            | Self::UnspendPoolMana { pip_id: _ }
            | Self::SelectCoinFlips { keep_indices: _ }
            | Self::SelectDieRolls { ignore_indices: _ }
            | Self::ChooseReplacement { index: _ }
            | Self::ChooseReplacementAndRemember { choice: _ }
            | Self::SetReplacementAutoChoice { selector: _ }
            | Self::ChooseEntryController { opponent: _ }
            | Self::OrderTriggers { order: _ }
            | Self::OrderCostReductions {
                order: _,
                hybrid_announcement: _,
            }
            | Self::CancelCast
            | Self::SubmitSideboard {
                main: _,
                sideboard: _,
            }
            | Self::ChoosePlayDraw { play_first: _ }
            | Self::ChooseStartingPlayer { player: _ }
            | Self::ChooseDrawStepPlayer { player: _ }
            | Self::ChooseOption { choice: _ }
            | Self::SubmitBid { amount: _ }
            | Self::SubmitVoteCandidate { candidate_index: _ }
            | Self::SubmitSpellbookDraft { card: _ }
            | Self::ChoosePile { pile: _ }
            | Self::ChooseBranch { index: _ }
            | Self::SubmitLifeRedistribution { option_index: _ }
            | Self::SelectModes { indices: _ }
            | Self::DecideOptionalCost { index: _ }
            | Self::ChooseAdventureFace { creature: _ }
            | Self::ChooseModalFace { back_face: _ }
            | Self::ChooseAlternativeCast { choice: _ }
            | Self::ChooseCastingVariant { index: _ }
            | Self::KeepAllCopyTargets
            | Self::ChoosePermanentTypeSlot { slot: _ }
            | Self::DecideOptionalEffect { accept: _ }
            | Self::ChooseResolutionOptionalPaymentBranch { choice: _ }
            | Self::DecideOptionalEffectAndRemember {
                choice: _,
                scope: _,
            }
            | Self::PayUnlessCost { pay: _ }
            | Self::SayPhrase {
                payment: _,
                seq: _,
                at_ms: _,
                report: _,
            }
            | Self::ChooseUnlessCostBranch { choice: _ }
            | Self::ChooseActivationCostBranch { index: _ }
            | Self::PayCombatTax { accept: _ }
            | Self::ChooseDungeon { dungeon: _ }
            | Self::ChooseDungeonRoom { room_index: _ }
            | Self::RollPlanarDie
            | Self::ChooseSecretAgendaNames { names: _ }
            | Self::DeclareCompanion { choice: _ }
            | Self::CompanionToHand
            | Self::DiscoverChoice { choice: _ }
            | Self::GraveyardPaidCastChoice { choice: _ }
            | Self::CascadeChoice { choice: _ }
            | Self::RippleChoice { choice: _ }
            | Self::ChooseTopOrBottom { top: _ }
            | Self::ChooseMutateMergeSide { side: _ }
            | Self::ChooseBattleProtector { protector: _ }
            | Self::SetAutoPass { mode: _ }
            | Self::CancelAutoPass
            | Self::SetPhaseStops { stops: _ }
            | Self::SetPriorityPassingMode {
                mode: _,
                boundary: _,
            }
            | Self::SetTriggerOrderTemplate { op: _ }
            | Self::SetLoopRecordingKey { key: _ }
            | Self::SubmitPayAmount { amount: _ }
            | Self::ChooseX { value: _ }
            | Self::SubmitPhyrexianChoices { choices: _ }
            | Self::ChooseManaColor {
                choice: _,
                count: _,
            }
            | Self::PayManaAbilityMana { payment: _ }
            | Self::ChooseSpecializeColor { color: _ }
            | Self::PassParadigmOffer
            | Self::GrantDebugPermission { player_id: _ }
            | Self::RevokeDebugPermission { player_id: _ }
            | Self::Concede { player_id: _ }
            | Self::RespondToShortcut { response: _ }
            | Self::DeclineShortcut
            | Self::PrecastCopyShortcut {
                epoch: _,
                response: _,
            }
            | Self::EndContinuousEffect {
                group: _,
                source_name: _,
                cost: _,
            }
            | Self::BeginResolveAll {
                max_resolutions: _,
                scope: _,
            }
            | Self::RespondResolveAllConsent {
                epoch: _,
                decision: _,
            }
            | Self::RevokeResolveAllConsent {
                epoch: _,
                representative: _,
            } => {}
        }
    }
}

impl ObjectRefs for AttackTarget {
    fn for_each_object_ref_mut(&mut self, f: &mut impl FnMut(ObjectRefMut<'_>)) {
        match self {
            AttackTarget::Planeswalker(v0) | AttackTarget::Battle(v0) => {
                v0.for_each_object_ref_mut(f);
            }
            AttackTarget::Player(_) => {}
        }
    }
}

impl ObjectRefs for MulliganChoice {
    fn for_each_object_ref_mut(&mut self, f: &mut impl FnMut(ObjectRefMut<'_>)) {
        match self {
            MulliganChoice::UseSerumPowder { object_id } => {
                object_id.for_each_object_ref_mut(f);
            }
            MulliganChoice::Keep | MulliganChoice::Mulligan | MulliganChoice::FreeReveal => {}
        }
    }
}

impl ObjectRefs for ManaSourceSelection {
    fn for_each_object_ref_mut(&mut self, f: &mut impl FnMut(ObjectRefMut<'_>)) {
        let ManaSourceSelection {
            source,
            ability_index: _,
            mana_type: _,
            output: _,
            atomic_combination: _,
            restrictions: _,
            penalty: _,
            taps_for_mana,
        } = self;
        source.for_each_object_ref_mut(f);
        taps_for_mana.for_each_object_ref_mut(f);
    }
}

impl ObjectRefs for LibraryTopArrangement {
    fn for_each_object_ref_mut(&mut self, f: &mut impl FnMut(ObjectRefMut<'_>)) {
        let LibraryTopArrangement {
            holder: _,
            top,
            bottom,
        } = self;
        top.for_each_object_ref_mut(f);
        bottom.for_each_object_ref_mut(f);
    }
}

impl ObjectRefs for CounterCostChoice {
    fn for_each_object_ref_mut(&mut self, f: &mut impl FnMut(ObjectRefMut<'_>)) {
        let CounterCostChoice {
            object_id,
            counter_type: _,
            count: _,
        } = self;
        object_id.for_each_object_ref_mut(f);
    }
}

impl ObjectRefs for OutsideGameSelection {
    fn for_each_object_ref_mut(&mut self, f: &mut impl FnMut(ObjectRefMut<'_>)) {
        match self {
            OutsideGameSelection::FaceUpExile { object_id } => {
                object_id.for_each_object_ref_mut(f);
            }
            OutsideGameSelection::Sideboard { sideboard_index: _ }
            | OutsideGameSelection::BoosterPack { pack_slot: _ }
            | OutsideGameSelection::Companion
            | OutsideGameSelection::LimitedBasicLand { land_type: _ } => {}
        }
    }
}

impl ObjectRefs for TargetRef {
    fn for_each_object_ref_mut(&mut self, f: &mut impl FnMut(ObjectRefMut<'_>)) {
        match self {
            TargetRef::Object(v0) => {
                v0.for_each_object_ref_mut(f);
            }
            TargetRef::Player(_) => {}
        }
    }
}

impl ObjectRefs for PriorityYieldOp {
    fn for_each_object_ref_mut(&mut self, f: &mut impl FnMut(ObjectRefMut<'_>)) {
        match self {
            PriorityYieldOp::Add {
                source_id,
                scope: _,
            } => {
                source_id.for_each_object_ref_mut(f);
            }
            PriorityYieldOp::Remove { target } => {
                target.for_each_object_ref_mut(f);
            }
            PriorityYieldOp::ClearAll => {}
        }
    }
}

impl ObjectRefs for MayTriggerAutoChoiceOp {
    fn for_each_object_ref_mut(&mut self, f: &mut impl FnMut(ObjectRefMut<'_>)) {
        match self {
            MayTriggerAutoChoiceOp::Remove { selector } => {
                selector.for_each_object_ref_mut(f);
            }
            MayTriggerAutoChoiceOp::ClearAll => {}
        }
    }
}

impl ObjectRefs for UnAction {
    fn for_each_object_ref_mut(&mut self, f: &mut impl FnMut(ObjectRefMut<'_>)) {
        match self {
            UnAction::SayGotcha { source_id, returns } => {
                source_id.for_each_object_ref_mut(f);
                returns.for_each_object_ref_mut(f);
            }
            UnAction::TouchObject { target } => {
                target.for_each_object_ref_mut(f);
            }
            UnAction::SetEnabled { enabled: _ } | UnAction::PerformTell { tell: _ } => {}
        }
    }
}

impl ObjectRefs for CounterMoveChoice {
    fn for_each_object_ref_mut(&mut self, f: &mut impl FnMut(ObjectRefMut<'_>)) {
        let CounterMoveChoice {
            destination_id,
            counter_type: _,
            count: _,
        } = self;
        destination_id.for_each_object_ref_mut(f);
    }
}

impl ObjectRefs for CounterRemovalResponse {
    fn for_each_object_ref_mut(&mut self, f: &mut impl FnMut(ObjectRefMut<'_>)) {
        match self {
            CounterRemovalResponse::Remove(v0) => {
                v0.for_each_object_ref_mut(f);
            }
            CounterRemovalResponse::Decline => {}
        }
    }
}

impl ObjectRefs for LearnOption {
    fn for_each_object_ref_mut(&mut self, f: &mut impl FnMut(ObjectRefMut<'_>)) {
        match self {
            LearnOption::Rummage { card_id } => {
                card_id.for_each_object_ref_mut(f);
            }
            LearnOption::Skip => {}
        }
    }
}

impl ObjectRefs for DebugAction {
    fn for_each_object_ref_mut(&mut self, f: &mut impl FnMut(ObjectRefMut<'_>)) {
        // A keyword, library position or token request is a definition AST, whose ids are rule
        // bindings rather than objects the action names.
        match self {
            DebugAction::MoveToZone {
                object_id,
                to_zone: _,
                library_position: _,
                simulate: _,
            }
            | DebugAction::RemoveObject { object_id }
            | DebugAction::Sacrifice { object_id }
            | DebugAction::SetBasePowerToughness {
                object_id,
                power: _,
                toughness: _,
            }
            | DebugAction::ModifyCounters {
                object_id,
                counter_type: _,
                delta: _,
            }
            | DebugAction::SetTapped {
                object_id,
                tapped: _,
            }
            | DebugAction::SetPrepared {
                object_id,
                prepared: _,
            }
            | DebugAction::SetController {
                object_id,
                controller: _,
            }
            | DebugAction::SetSummoningSickness { object_id, sick: _ }
            | DebugAction::SetFaceState {
                object_id,
                face_down: _,
                transformed: _,
                flipped: _,
            }
            | DebugAction::Detach { object_id }
            | DebugAction::GrantKeyword {
                object_id,
                keyword: _,
            }
            | DebugAction::RemoveKeyword {
                object_id,
                keyword: _,
            } => {
                object_id.for_each_object_ref_mut(f);
            }
            DebugAction::CreateCard {
                card_name: _,
                owner: _,
                zone: _,
                count: _,
                attach_to,
                run_etb: _,
                nonlegendary: _,
                creation_kind: _,
            } => {
                attach_to.for_each_object_ref_mut(f);
            }
            DebugAction::Attach { object_id, target } => {
                object_id.for_each_object_ref_mut(f);
                target.for_each_object_ref_mut(f);
            }
            DebugAction::CreateTokenCopy {
                source_id,
                owner: _,
                count: _,
                nonlegendary: _,
            } => {
                source_id.for_each_object_ref_mut(f);
            }
            DebugAction::DrawCards {
                player_id: _,
                count: _,
            }
            | DebugAction::Mill {
                player_id: _,
                count: _,
            }
            | DebugAction::Reveal {
                player_id: _,
                count: _,
            }
            | DebugAction::ShuffleLibrary { player_id: _ }
            | DebugAction::Proliferate { player_id: _ }
            | DebugAction::SetLife {
                player_id: _,
                life: _,
            }
            | DebugAction::GainLife {
                player_id: _,
                amount: _,
            }
            | DebugAction::LoseLife {
                player_id: _,
                amount: _,
            }
            | DebugAction::ModifyPlayerCounters {
                player_id: _,
                counter_kind: _,
                delta: _,
            }
            | DebugAction::ModifyEnergy {
                player_id: _,
                delta: _,
            }
            | DebugAction::GivePlayerCounters {
                player_id: _,
                counter_kind: _,
                count: _,
            }
            | DebugAction::GiveEnergy {
                player_id: _,
                count: _,
            }
            | DebugAction::AddMana {
                player_id: _,
                mana: _,
            }
            | DebugAction::SetInfiniteMana {
                player_id: _,
                enabled: _,
            }
            | DebugAction::SetPhase {
                phase: _,
                active_player: _,
            }
            | DebugAction::RunStateBasedActions
            | DebugAction::CreateToken {
                request: _,
                count: _,
                run_etb: _,
            } => {}
        }
    }
}

impl ObjectRefs for DecisionTemplate {
    fn for_each_object_ref_mut(&mut self, f: &mut impl FnMut(ObjectRefMut<'_>)) {
        let DecisionTemplate {
            owner: _,
            decisions,
            replay: _,
            key,
        } = self;
        key.for_each_object_ref_mut(f);
        decisions.for_each_object_ref_mut(f);
    }
}

impl ObjectRefs for TapsForManaSelection {
    fn for_each_object_ref_mut(&mut self, f: &mut impl FnMut(ObjectRefMut<'_>)) {
        let TapsForManaSelection {
            source,
            occurrence,
            production_override: _,
        } = self;
        source.for_each_object_ref_mut(f);
        occurrence.for_each_object_ref_mut(f);
    }
}

impl ObjectRefs for YieldTarget {
    fn for_each_object_ref_mut(&mut self, f: &mut impl FnMut(ObjectRefMut<'_>)) {
        match self {
            YieldTarget::ThisObject {
                source_id,
                incarnation,
                trigger_description: _,
            } => {
                if let Some(incarnation) = incarnation {
                    f(ObjectRefMut::Incarnation(*source_id, incarnation));
                }
                source_id.for_each_object_ref_mut(f);
            }
            YieldTarget::AllCopies {
                card_id: _,
                trigger_description: _,
            } => {}
        }
    }
}

impl ObjectRefs for MayTriggerAutoChoiceSelector {
    fn for_each_object_ref_mut(&mut self, f: &mut impl FnMut(ObjectRefMut<'_>)) {
        match self {
            MayTriggerAutoChoiceSelector::ExactInstance {
                player: _,
                source_id,
                origin,
            } => {
                source_id.for_each_object_ref_mut(f);
                origin.for_each_object_ref_mut(f);
            }
            MayTriggerAutoChoiceSelector::SameCard {
                player: _,
                printed_ref: _,
                printed_occurrence: _,
            } => {}
        }
    }
}

impl ObjectRefs for AttachTarget {
    fn for_each_object_ref_mut(&mut self, f: &mut impl FnMut(ObjectRefMut<'_>)) {
        match self {
            AttachTarget::Object(v0) => {
                v0.for_each_object_ref_mut(f);
            }
            AttachTarget::Player(_) => {}
        }
    }
}

impl ObjectRefs for PinnedDecision {
    fn for_each_object_ref_mut(&mut self, f: &mut impl FnMut(ObjectRefMut<'_>)) {
        match self {
            PinnedDecision::Order { slot, pos: _ }
            | PinnedDecision::Mode { slot, indices: _ }
            | PinnedDecision::MayChoice { slot, take: _ }
            | PinnedDecision::UnlessBreak { slot, pay: _ }
            | PinnedDecision::ConvokeTaps { slot }
            | PinnedDecision::ManaColor { slot, color: _ }
            | PinnedDecision::CleanupDiscard { slot } => {
                slot.for_each_object_ref_mut(f);
            }
            PinnedDecision::Targets { slot, targets } => {
                slot.for_each_object_ref_mut(f);
                targets.for_each_object_ref_mut(f);
            }
        }
    }
}

impl ObjectRefs for DecisionGroupKey {
    fn for_each_object_ref_mut(&mut self, f: &mut impl FnMut(ObjectRefMut<'_>)) {
        let DecisionGroupKey { sources, kind: _ } = self;
        for (source, _) in sources {
            source.for_each_object_ref_mut(f);
        }
    }
}

impl ObjectRefs for TriggerDefinitionOccurrenceRef {
    fn for_each_object_ref_mut(&mut self, f: &mut impl FnMut(ObjectRefMut<'_>)) {
        match self {
            TriggerDefinitionOccurrenceRef::ExpandedGrant {
                grant_instance: _,
                provider,
                provider_output_index: _,
            } => {
                provider.for_each_object_ref_mut(f);
            }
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
}

impl ObjectRefs for MayTriggerOrigin {
    fn for_each_object_ref_mut(&mut self, f: &mut impl FnMut(ObjectRefMut<'_>)) {
        match self {
            MayTriggerOrigin::Definition { definition_ref } => {
                definition_ref.for_each_object_ref_mut(f);
            }
            MayTriggerOrigin::Printed { trigger_index: _ }
            | MayTriggerOrigin::Keyword { keyword: _ } => {}
        }
    }
}

impl ObjectRefs for DecisionSlot {
    fn for_each_object_ref_mut(&mut self, f: &mut impl FnMut(ObjectRefMut<'_>)) {
        let DecisionSlot {
            source,
            point: _,
            index: _,
        } = self;
        source.for_each_object_ref_mut(f);
    }
}

impl ObjectRefs for TargetPin {
    fn for_each_object_ref_mut(&mut self, f: &mut impl FnMut(ObjectRefMut<'_>)) {
        match self {
            TargetPin::ByIdentity(v0) => {
                v0.for_each_object_ref_mut(f);
            }
            TargetPin::Scheduled(v0) => {
                v0.for_each_object_ref_mut(f);
            }
            TargetPin::Player(_) => {}
        }
    }
}

impl ObjectRefs for TriggerDefinitionRef {
    fn for_each_object_ref_mut(&mut self, f: &mut impl FnMut(ObjectRefMut<'_>)) {
        let TriggerDefinitionRef { source, occurrence } = self;
        source.for_each_object_ref_mut(f);
        occurrence.for_each_object_ref_mut(f);
    }
}

impl ObjectRefs for TargetSchedule {
    fn for_each_object_ref_mut(&mut self, f: &mut impl FnMut(ObjectRefMut<'_>)) {
        match self {
            TargetSchedule::Constant(v0) => {
                v0.for_each_object_ref_mut(f);
            }
            TargetSchedule::RoundRobin(v0) => {
                v0.for_each_object_ref_mut(f);
            }
            TargetSchedule::Piecewise(v0) => {
                for (_, ranking) in v0 {
                    ranking.for_each_object_ref_mut(f);
                }
            }
        }
    }
}

impl ObjectRefs for Ranking {
    fn for_each_object_ref_mut(&mut self, f: &mut impl FnMut(ObjectRefMut<'_>)) {
        let mut subjects: Vec<AnnouncementSubject> = self.iter().cloned().collect();
        subjects.for_each_object_ref_mut(f);
        if let Ok(ranking) = Ranking::new(subjects) {
            *self = ranking;
        }
    }
}

impl ObjectRefs for AnnouncementSubject {
    fn for_each_object_ref_mut(&mut self, f: &mut impl FnMut(ObjectRefMut<'_>)) {
        match self {
            AnnouncementSubject::Object(v0) => {
                v0.for_each_object_ref_mut(f);
            }
            AnnouncementSubject::Seat(_) => {}
        }
    }
}

impl GameAction {
    /// Un-card (no CR entry): stamp a host-observed action with the host's own
    /// clock (epoch milliseconds).
    ///
    /// The instant of a spoken observation is evidence the engine judges, so a
    /// host must never trust one supplied by a remote seat: it relays the
    /// action stamped at its own receipt, exactly as a contest click is
    /// stamped at the host. Every other action carries no host instant and is
    /// returned unchanged.
    pub fn stamped_by_host(self, now_ms: u64) -> Self {
        match self {
            Self::SayPhrase {
                payment,
                seq,
                report,
                ..
            } => Self::SayPhrase {
                payment,
                seq,
                at_ms: now_ms,
                report,
            },
            other => other,
        }
    }

    /// Returns the enum variant name as a static string (e.g., `"CastSpell"`, `"PassPriority"`).
    /// Useful for structured logging without the full `Debug` representation.
    pub fn variant_name(&self) -> &'static str {
        self.into()
    }

    /// The pick of `mode` for `actor` as a client makes it on `board`: an
    /// `AutoPass` pick names the boundary `board` is at, so the engine takes it
    /// only while no later boundary has begun (see `SetPriorityPassingMode`).
    pub fn pick_priority_passing_mode(
        board: &super::game_state::GameState,
        actor: PlayerId,
        mode: PriorityPassingMode,
    ) -> Self {
        GameAction::SetPriorityPassingMode {
            mode,
            boundary: (mode == PriorityPassingMode::AutoPass)
                .then(|| board.auto_pass_boundary(actor)),
        }
    }

    /// Whether this is an actor-scoped UI preference action.
    ///
    /// These mutations are legal in every `WaitingFor` state, do not change
    /// game progression, and must not trigger auto-pass advancement at the engine
    /// boundary. The authenticated actor is the only preference owner.
    pub fn is_actor_scoped_preference(&self) -> bool {
        matches!(
            self,
            GameAction::CancelAutoPass
                | GameAction::SetPhaseStops { .. }
                | GameAction::SetPriorityPassingMode { .. }
                | GameAction::SetPriorityYield { .. }
                | GameAction::SetMayTriggerAutoChoice { .. }
                | GameAction::SetReplacementAutoChoice { .. }
                | GameAction::UnAction {
                    action: super::un_actions::UnAction::SetEnabled { .. },
                }
                | GameAction::SetTriggerOrderTemplate { .. }
                | GameAction::SetLoopRecordingKey { .. }
                | GameAction::ReorderHand { .. }
        )
    }

    /// Whether this action names the submitting seat itself rather than a
    /// decision slot the engine is waiting on.
    ///
    /// CR 724.5b: the controller of another player can't make choices or
    /// decisions for that player that aren't called for by the rules or by any
    /// objects. A UI preference mutates the submitter's own slot and a debug
    /// capability grant authorizes the submitting connection — neither is such
    /// a choice, so controlling a player must not redirect either one.
    ///
    /// The non-`Fresh` entries in `game::interaction::kind_continuity` are
    /// submitter-scoped (`continuity_table_is_exhaustive_and_exact`). At a
    /// declaration, `SetAutoPass` can preserve the open interaction while
    /// still requiring the normal seat check. `Debug`, `SayGotcha`, and
    /// `TouchObject` at Priority are submitter-scoped with `Fresh` continuity.
    pub fn is_submitter_scoped(&self) -> bool {
        self.is_actor_scoped_preference()
            || matches!(
                self,
                GameAction::Debug(_)
                    | GameAction::GrantDebugPermission { .. }
                    | GameAction::RevokeDebugPermission { .. }
                    | GameAction::UnAction { .. }
            )
    }

    /// Issue #4878: allocation-free total order over `GameAction`, used for
    /// deterministic AI candidate / legal-action sorting. Orders by the
    /// `GameActionKind` discriminant first, then by payload fields, so equal
    /// scores never depend on `HashSet`/`HashMap` allocation-order iteration.
    /// Replaces the previous `format!("{:?}", action)` sort keys — no `Debug`
    /// formatting is used for ordering.
    pub fn cmp_stable(&self, other: &Self) -> std::cmp::Ordering {
        super::action_stable_order::cmp_game_actions(self, other)
    }

    /// CR 605.3a: Whether this action is a mana ability activation.
    ///
    /// Mana abilities are excluded from the flat `legal_actions()` result
    /// because they do not represent meaningful priority decisions. They are
    /// still exposed through the engine-authored per-object action grouping so
    /// frontends can render mana affordances without inferring them locally.
    pub fn is_mana_ability(&self) -> bool {
        matches!(
            self,
            GameAction::TapLandForMana { .. }
                | GameAction::ActivateManaSource { .. }
                | GameAction::UntapLandForMana { .. }
                // CR 118.3a: pinning/unpinning a pool unit is a mana-payment-window
                // action; classifying it here keeps it out of AI priority-action
                // candidates via the single !is_mana_ability authority.
                | GameAction::SpendPoolMana { .. }
                | GameAction::UnspendPoolMana { .. }
        )
    }

    /// The payment preference carried by this action, if it is one of the
    /// cast-family variants (CR 601.2g) or an activation (CR 602.2b), including
    /// a land's mana ability (CR 605.3a).
    pub(crate) fn payment_mode_mut(&mut self) -> Option<&mut CastPaymentMode> {
        match self {
            GameAction::CastSpell { payment_mode, .. }
            | GameAction::ActivateAbility { payment_mode, .. }
            | GameAction::TapLandForMana { payment_mode, .. }
            | GameAction::CastSpellForFree { payment_mode, .. }
            | GameAction::CastSpellAsMiracle { payment_mode, .. }
            | GameAction::CastSpellAsMadness { payment_mode, .. }
            | GameAction::CastSpellAsSneak { payment_mode, .. }
            | GameAction::CastSpellAsWebSlinging { payment_mode, .. } => Some(payment_mode),
            _ => None,
        }
    }

    /// Object identities explicitly named by this action, in first-seen payload
    /// order with duplicates removed. This is deliberately exhaustive so a new
    /// action variant cannot silently omit identities from a rejection.
    pub fn related_object_ids(&self) -> Vec<ObjectId> {
        let mut ids = Vec::new();
        self.clone().for_each_object_ref_mut(&mut |object| {
            if let ObjectRefMut::Id(id) = object {
                if !ids.contains(id) {
                    ids.push(*id);
                }
            }
        });
        ids
    }

    /// Engine-side authoritative mapping from action → permanent it acts on.
    ///
    /// Used by `legal_actions_full` to group legal actions by source
    /// permanent so the frontend can look up "what can I do with this card?"
    /// via a single map lookup instead of introspecting `GameAction` variants
    /// (which would push engine-owned structural knowledge into the client).
    ///
    /// Returns `Some(id)` for actions that act on a single permanent or
    /// hand-zone card object; `None` for global actions (`PassPriority`,
    /// `MulliganDecision`, etc.) and for multi-target actions whose "source"
    /// is ambiguous (`DeclareAttackers`, `AssignCombatDamage`, etc.).
    ///
    /// EXHAUSTIVE: every variant must be classified. Adding a new variant
    /// without updating this method is a compile-time error.
    pub fn source_object(&self) -> Option<ObjectId> {
        match self {
            GameAction::ChooseMeldPair { source_id, .. } => Some(*source_id),
            GameAction::ChooseEntryAttackTarget { .. } => None,
            GameAction::PlayLand { object_id, .. } => Some(*object_id),
            GameAction::CastSpell { object_id, .. } => Some(*object_id),
            GameAction::Foretell { object_id, .. } => Some(*object_id),
            GameAction::CastSpellAsSneak { hand_object, .. } => Some(*hand_object),
            GameAction::CastSpellAsWebSlinging { hand_object, .. } => Some(*hand_object),
            GameAction::ActivateNinjutsu {
                ninjutsu_object_id, ..
            } => Some(*ninjutsu_object_id),
            GameAction::CastSpellForFree { object_id, .. }
            | GameAction::CastSpellAsMiracle { object_id, .. }
            | GameAction::CastSpellAsMadness { object_id, .. } => Some(*object_id),
            GameAction::ActivateAbility { source_id, .. } => Some(*source_id),
            GameAction::TapLandForMana { selection, .. } => Some(selection.source.object_id),
            GameAction::ActivateManaSource { selection } => Some(selection.source.object_id),
            GameAction::UntapLandForMana { object_id } => Some(*object_id),
            // CR 118.3a: act on a pool pip, not a battlefield object.
            GameAction::SpendPoolMana { .. } | GameAction::UnspendPoolMana { .. } => None,
            GameAction::Equip { equipment_id, .. } => Some(*equipment_id),
            GameAction::CrewVehicle { vehicle_id, .. } => Some(*vehicle_id),
            GameAction::ActivateStation { spacecraft_id, .. } => Some(*spacecraft_id),
            GameAction::SaddleMount { mount_id, .. } => Some(*mount_id),
            GameAction::Transform { object_id } => Some(*object_id),
            GameAction::UnlockRoomDoor { object_id, .. } => Some(*object_id),
            GameAction::DeployCreature { creature, .. } => Some(*creature),
            GameAction::ChooseRoomDoor { object_id, .. } => Some(*object_id),
            GameAction::PlayFaceDown { object_id, .. } => Some(*object_id),
            GameAction::TurnFaceUp { object_id, .. } => Some(*object_id),
            GameAction::ChooseRingBearer { target } => Some(*target),
            GameAction::ChoosePair { partner } => *partner,
            GameAction::ChooseDamageSource { source } => Some(*source),
            GameAction::ChooseUntap { object_id, .. } => Some(*object_id),
            GameAction::ChooseEnlist { target } => *target,
            GameAction::TapForConvoke { object_id, .. } => Some(*object_id),
            GameAction::ChooseLegend { keep } => Some(*keep),
            GameAction::CastPreparedCopy { source } => Some(*source),
            GameAction::CastParadigmCopy { source } => Some(*source),
            // Actions with no per-permanent anchor.
            GameAction::PassPriority
            | GameAction::ChooseExert { .. }
            | GameAction::DeclareAttackers { .. }
            | GameAction::DeclareBlockers { .. }
            | GameAction::MulliganDecision { .. }
            | GameAction::ReorderHand { .. }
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
            | GameAction::CancelCast
            | GameAction::BackToManaPayment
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
            | GameAction::SelectModes { .. }
            | GameAction::DecideOptionalCost { .. }
            | GameAction::RespondToSpliceOffer { .. }
            | GameAction::ChooseAdventureFace { .. }
            | GameAction::ChooseModalFace { .. }
            | GameAction::ChooseAlternativeCast { .. }
            | GameAction::ChooseCastingVariant { .. }
            | GameAction::KeepAllCopyTargets
            | GameAction::ChoosePermanentTypeSlot { .. }
            | GameAction::DecideOptionalEffect { .. }
            | GameAction::ChooseResolutionOptionalPaymentBranch { .. }
            | GameAction::DecideOptionalEffectAndRemember { .. }
            | GameAction::PayUnlessCost { .. }
            | GameAction::SayPhrase { .. }
            | GameAction::ChooseUnlessCostBranch { .. }
            | GameAction::PayCombatTax { .. }
            | GameAction::ChooseDungeon { .. }
            | GameAction::ChooseDungeonRoom { .. }
            | GameAction::RollPlanarDie
            | GameAction::ChooseSpecializeColor { .. }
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
            | GameAction::ChooseClashOpponent { .. }
            | GameAction::ChooseZoneOpponentChooser { .. }
            | GameAction::ChoosePileOpponent { .. }
            | GameAction::ChooseAnnouncingOpponent { .. }
            | GameAction::ChooseGiftRecipient { .. }
            | GameAction::ChooseAssistPlayer { .. }
            | GameAction::CommitAssistPayment { .. }
            | GameAction::ChooseBattleProtector { .. }
            | GameAction::AssignSectors { .. }
            | GameAction::SetAutoPass { .. }
            | GameAction::CancelAutoPass
            | GameAction::SetPhaseStops { .. }
            | GameAction::SetPriorityPassingMode { .. }
            | GameAction::SetPriorityYield { .. }
            | GameAction::SetMayTriggerAutoChoice { .. }
                | GameAction::SetReplacementAutoChoice { .. }
            | GameAction::UnAction { .. }
            | GameAction::SetTriggerOrderTemplate { .. }
            | GameAction::SetLoopRecordingKey { .. }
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
            | GameAction::PassParadigmOffer
            | GameAction::Concede { .. }
            | GameAction::Debug(_)
            | GameAction::GrantDebugPermission { .. }
            | GameAction::RevokeDebugPermission { .. }
            // CR 733.2a/b/c: loop-shortcut protocol actions act on the whole loop, not a
            // single permanent.
            | GameAction::DeclareShortcut { .. }
            | GameAction::RespondToShortcut { .. }
            | GameAction::DeclineShortcut
            | GameAction::PrecastCopyShortcut { .. }
            | GameAction::BeginResolveAll { .. }
            | GameAction::RespondResolveAllConsent { .. }
            | GameAction::RevokeResolveAllConsent { .. }
            // CR 116.2c: the payload names a continuous-effect GROUP, not a
            // permanent — a global action with no source object (frontend
            // Pattern A). The Licid that installed the effect is not addressed
            // by this action.
            | GameAction::EndContinuousEffect { .. }
            | GameAction::ChooseActivationCostBranch { .. } => None,
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    /// U1: the wire shape of the sandbox give actions, pinned for the phase-3
    /// TypeScript mirror.
    #[test]
    fn u1_give_actions_wire_shape() {
        let give_counters = DebugAction::GivePlayerCounters {
            player_id: PlayerId(1),
            counter_kind: PlayerCounterKind::Rad,
            count: 3,
        };
        assert_eq!(
            serde_json::to_value(&give_counters).unwrap(),
            serde_json::json!({
                "type": "GivePlayerCounters",
                "data": { "player_id": 1, "counter_kind": "Rad", "count": 3 }
            })
        );
        let give_energy = DebugAction::GiveEnergy {
            player_id: PlayerId(0),
            count: 2,
        };
        assert_eq!(
            serde_json::to_value(&give_energy).unwrap(),
            serde_json::json!({
                "type": "GiveEnergy",
                "data": { "player_id": 0, "count": 2 }
            })
        );
        for action in [give_counters, give_energy] {
            let json = serde_json::to_string(&action).unwrap();
            assert_eq!(serde_json::from_str::<DebugAction>(&json).unwrap(), action);
        }
    }

    #[test]
    fn pass_priority_serializes_as_tagged_union() {
        let action = GameAction::PassPriority;
        let json = serde_json::to_value(&action).unwrap();
        assert_eq!(json["type"], "PassPriority");
        assert!(json.get("data").is_none());
    }

    #[test]
    fn companion_declaration_requires_an_explicit_response() {
        let action = GameAction::DeclareCompanion {
            choice: crate::types::game_state::CompanionDeclaration::Decline,
        };
        let json = serde_json::to_value(&action).unwrap();
        assert_eq!(json["data"]["choice"]["type"], "Decline");

        let legacy = r#"{
            "type":"DeclareCompanion",
            "data":{"card_index":0}
        }"#;
        assert!(serde_json::from_str::<GameAction>(legacy).is_err());
    }

    #[test]
    fn play_land_serializes_with_data() {
        let action = GameAction::PlayLand {
            object_id: ObjectId(99),
            card_id: CardId(42),
        };
        let json = serde_json::to_value(&action).unwrap();
        assert_eq!(json["type"], "PlayLand");
        assert_eq!(json["data"]["card_id"], 42);
        assert_eq!(json["data"]["object_id"], 99);
    }

    #[test]
    fn cast_spell_serializes_with_targets() {
        let action = GameAction::CastSpell {
            object_id: ObjectId(5),
            card_id: CardId(1),
            targets: vec![ObjectId(10), ObjectId(20)],

            payment_mode: crate::types::game_state::CastPaymentMode::Auto,
        };
        let json = serde_json::to_value(&action).unwrap();
        assert_eq!(json["type"], "CastSpell");
        assert_eq!(json["data"]["object_id"], 5);
        assert_eq!(json["data"]["targets"], serde_json::json!([10, 20]));
    }

    #[test]
    fn mulligan_decision_roundtrips() {
        let action = GameAction::MulliganDecision {
            choice: MulliganChoice::Keep,
        };
        let serialized = serde_json::to_string(&action).unwrap();
        let deserialized: GameAction = serde_json::from_str(&serialized).unwrap();
        assert_eq!(action, deserialized);
    }

    #[test]
    fn deserialize_from_tagged_json() {
        let json = r#"{"type":"PassPriority"}"#;
        let action: GameAction = serde_json::from_str(json).unwrap();
        assert_eq!(action, GameAction::PassPriority);
    }

    #[test]
    fn declare_attackers_with_attack_targets_roundtrips() {
        use crate::game::combat::AttackTarget;
        use crate::types::player::PlayerId;

        let action = GameAction::DeclareAttackers {
            attacks: vec![
                (ObjectId(1), AttackTarget::Player(PlayerId(1))),
                (ObjectId(2), AttackTarget::Planeswalker(ObjectId(99))),
            ],
            bands: vec![],
        };
        let serialized = serde_json::to_string(&action).unwrap();
        let deserialized: GameAction = serde_json::from_str(&serialized).unwrap();
        assert_eq!(action, deserialized);
    }

    #[test]
    fn attack_target_serializes_as_tagged_union() {
        use crate::game::combat::AttackTarget;
        use crate::types::player::PlayerId;

        let target = AttackTarget::Player(PlayerId(1));
        let json = serde_json::to_value(target).unwrap();
        assert_eq!(json["type"], "Player");
        assert_eq!(json["data"], 1);

        let target = AttackTarget::Planeswalker(ObjectId(42));
        let json = serde_json::to_value(target).unwrap();
        assert_eq!(json["type"], "Planeswalker");
        assert_eq!(json["data"], 42);
    }

    #[test]
    fn declare_attackers_empty_attacks_roundtrips() {
        let action = GameAction::DeclareAttackers {
            attacks: Vec::new(),
            bands: vec![],
        };
        let serialized = serde_json::to_string(&action).unwrap();
        let deserialized: GameAction = serde_json::from_str(&serialized).unwrap();
        assert_eq!(action, deserialized);
    }

    #[test]
    fn set_priority_passing_mode_roundtrips_with_bounded_scalar_payload() {
        let action = GameAction::SetPriorityPassingMode {
            mode: crate::types::game_state::PriorityPassingMode::SkipLowUseWindows,
            boundary: None,
        };
        let json = serde_json::to_value(&action).unwrap();
        assert_eq!(
            json,
            serde_json::json!({
                "type": "SetPriorityPassingMode",
                "data": { "mode": "SkipLowUseWindows" }
            })
        );
        assert_eq!(serde_json::from_value::<GameAction>(json).unwrap(), action);
        assert_eq!(action.source_object(), None);
    }

    /// An Auto-pass pick carries its expiry boundary on the wire, and a pick
    /// written before the boundary existed still decodes (without one).
    #[test]
    fn set_priority_passing_mode_carries_the_boundary_an_auto_pass_pick_names() {
        use crate::types::game_state::PriorityPassingMode::{AutoPass, FullControl};

        let pick = GameAction::SetPriorityPassingMode {
            mode: AutoPass,
            boundary: Some(2),
        };
        let json = serde_json::to_value(&pick).unwrap();
        assert_eq!(
            json,
            serde_json::json!({
                "type": "SetPriorityPassingMode",
                "data": { "mode": "AutoPass", "boundary": 2 }
            })
        );
        assert_eq!(serde_json::from_value::<GameAction>(json).unwrap(), pick);

        for (mode, text) in [(FullControl, "FullControl"), (AutoPass, "AutoPass")] {
            let legacy = serde_json::json!({
                "type": "SetPriorityPassingMode",
                "data": { "mode": text }
            });
            assert_eq!(
                serde_json::from_value::<GameAction>(legacy).unwrap(),
                GameAction::SetPriorityPassingMode {
                    mode,
                    boundary: None
                },
                "a pick without a boundary decodes as one that names none"
            );
        }
    }

    #[test]
    fn source_object_for_every_permanent_action_variant() {
        let oid = ObjectId(7);
        let cid = CardId(1);
        let cases: &[(GameAction, Option<ObjectId>)] = &[
            (
                GameAction::PlayLand {
                    object_id: oid,
                    card_id: cid,
                },
                Some(oid),
            ),
            (
                GameAction::CastSpell {
                    object_id: oid,
                    card_id: cid,
                    targets: vec![],

                    payment_mode: crate::types::game_state::CastPaymentMode::Auto,
                },
                Some(oid),
            ),
            (
                GameAction::Foretell {
                    object_id: oid,
                    card_id: cid,
                },
                Some(oid),
            ),
            (
                GameAction::ActivateAbility {
                    source_id: oid,
                    ability_index: 0,
                    payment_mode: CastPaymentMode::Auto,
                },
                Some(oid),
            ),
            (
                GameAction::ActivateNinjutsu {
                    ninjutsu_object_id: oid,
                    creature_to_return: ObjectId(99),
                },
                Some(oid),
            ),
            (
                GameAction::CastSpellAsWebSlinging {
                    hand_object: oid,
                    card_id: cid,
                    creature_to_return: ObjectId(99),

                    payment_mode: crate::types::game_state::CastPaymentMode::Auto,
                },
                Some(oid),
            ),
            (
                GameAction::TapLandForMana {
                    selection: crate::types::mana::ManaSourceSelection {
                        source: crate::types::identifiers::ObjectIncarnationRef {
                            object_id: oid,
                            incarnation: 0,
                        },
                        ability_index: None,
                        mana_type: crate::types::mana::ManaType::Green,
                        output: crate::types::mana::ManaSourceOutput::Concrete(
                            crate::types::mana::ManaType::Green,
                        ),
                        atomic_combination: None,
                        restrictions: Vec::new(),
                        penalty: crate::types::mana::ManaSourcePenalty::None,
                        taps_for_mana: Vec::new(),
                    },
                    payment_mode: CastPaymentMode::Auto,
                },
                Some(oid),
            ),
            (GameAction::UntapLandForMana { object_id: oid }, Some(oid)),
            (
                GameAction::Equip {
                    equipment_id: oid,
                    target_id: ObjectId(99),
                },
                Some(oid),
            ),
            (
                GameAction::CrewVehicle {
                    vehicle_id: oid,
                    creature_ids: vec![],
                },
                Some(oid),
            ),
            (
                GameAction::ActivateStation {
                    spacecraft_id: oid,
                    creature_id: None,
                },
                Some(oid),
            ),
            (
                GameAction::SaddleMount {
                    mount_id: oid,
                    creature_ids: vec![],
                },
                Some(oid),
            ),
            (GameAction::Transform { object_id: oid }, Some(oid)),
            (
                GameAction::PlayFaceDown {
                    object_id: oid,
                    card_id: cid,
                },
                Some(oid),
            ),
            (
                GameAction::TurnFaceUp {
                    object_id: oid,
                    x: Some(0),
                },
                Some(oid),
            ),
            (
                GameAction::TapForConvoke {
                    object_id: oid,
                    mana_type: super::super::mana::ManaType::White,
                },
                Some(oid),
            ),
            (GameAction::ChooseLegend { keep: oid }, Some(oid)),
            // Non-permanent actions return None.
            (GameAction::PassPriority, None),
            (
                GameAction::MulliganDecision {
                    choice: MulliganChoice::Keep,
                },
                None,
            ),
            (GameAction::CancelCast, None),
            (GameAction::CompanionToHand, None),
            // CR 116.2c: the group key is not an ObjectId — no source object.
            (
                GameAction::EndContinuousEffect {
                    group: crate::types::game_state::EndEffectGroupId(1),
                    source_name: "Calming Licid".to_string(),
                    cost: crate::types::mana::ManaCost::zero(),
                },
                None,
            ),
            (GameAction::CancelAutoPass, None),
            // CR 704.5u: a bulk list answer has no single anchor — no source.
            (
                GameAction::AssignSectors {
                    assignments: vec![SectorAssignment {
                        creature: oid,
                        sector: Sector::Alpha,
                    }],
                },
                None,
            ),
            (
                GameAction::SetPriorityPassingMode {
                    mode: crate::types::game_state::PriorityPassingMode::SkipLowUseWindows,
                    boundary: None,
                },
                None,
            ),
        ];
        for (action, expected) in cases {
            assert_eq!(
                action.source_object(),
                *expected,
                "source_object mismatch for {}",
                action.variant_name()
            );
        }
    }

    /// CR 400.7: every object an action names is in its projection, including a counter-removal
    /// choice (Rhys, the Evermore's "Remove any number of counters from target creature you
    /// control"), a spoken gotcha and a touched object, a tapped land's triggered mana source,
    /// and the definition source of a stored may-trigger choice; an action naming only players or
    /// nothing names no object.
    #[test]
    fn related_object_ids_name_every_object_an_action_names() {
        use crate::types::ability::TriggerBaseSetInstanceRef;
        use crate::types::game_state::ProductionOverride;
        use crate::types::mana::{ManaSourceOutput, ManaSourcePenalty};
        let at = |id: u64| ObjectIncarnationRef::of(ObjectId(id), 0);
        let counters = GameAction::ChooseCountersToRemove {
            response: CounterRemovalResponse::Remove(vec![CounterCostChoice {
                object_id: ObjectId(1),
                counter_type: CounterType::Plus1Plus1,
                count: 1,
            }]),
        };
        assert_eq!(counters.related_object_ids(), vec![ObjectId(1)]);
        let gotcha = GameAction::UnAction {
            action: UnAction::SayGotcha {
                source_id: ObjectId(2),
                returns: ObjectId(3),
            },
        };
        assert_eq!(gotcha.related_object_ids(), vec![ObjectId(2), ObjectId(3)]);
        let touch = GameAction::UnAction {
            action: UnAction::TouchObject { target: at(4) },
        };
        assert_eq!(touch.related_object_ids(), vec![ObjectId(4)]);
        let printed = TriggerDefinitionOccurrenceRef::Printed {
            base_set: TriggerBaseSetInstanceRef::INITIAL,
            printed_index: 0,
        };
        let tap = GameAction::TapLandForMana {
            selection: ManaSourceSelection {
                source: at(5),
                ability_index: None,
                mana_type: ManaType::Green,
                output: ManaSourceOutput::Concrete(ManaType::Green),
                atomic_combination: None,
                restrictions: Vec::new(),
                penalty: ManaSourcePenalty::None,
                taps_for_mana: vec![TapsForManaSelection {
                    source: at(6),
                    occurrence: printed.clone(),
                    production_override: ProductionOverride::SingleColor(ManaType::Green),
                }],
            },
            payment_mode: CastPaymentMode::Auto,
        };
        assert_eq!(tap.related_object_ids(), vec![ObjectId(5), ObjectId(6)]);
        let may = GameAction::SetMayTriggerAutoChoice {
            op: MayTriggerAutoChoiceOp::Remove {
                selector: MayTriggerAutoChoiceSelector::ExactInstance {
                    player: PlayerId(0),
                    source_id: ObjectId(7),
                    origin: MayTriggerOrigin::Definition {
                        definition_ref: TriggerDefinitionRef {
                            source: at(8),
                            occurrence: printed,
                        },
                    },
                },
            },
        };
        assert_eq!(may.related_object_ids(), vec![ObjectId(7), ObjectId(8)]);
        assert!(GameAction::PassPriority.related_object_ids().is_empty());
        assert!(GameAction::ChooseStartingPlayer {
            player: PlayerId(1)
        }
        .related_object_ids()
        .is_empty());
    }
}
