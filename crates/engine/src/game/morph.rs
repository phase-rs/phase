use crate::game::game_object::ObjectIncarnationRefExt;
use crate::types::ability::{
    AbilityCost, AbilityDefinition, FaceDownBody, ReplacementDefinition, StaticDefinition,
    TriggerDefinition,
};
use crate::types::card_type::{CardType, CoreType};
use crate::types::events::GameEvent;
use crate::types::game_state::{
    GameState, ManaAmountComposition, PayableResource, PendingCostMoveResume, TurnFaceUpMoveKind,
    WaitingFor,
};
use crate::types::identifiers::{CardId, ObjectId, ObjectIncarnationRef, LEGACY_INCARNATION};
use crate::types::keywords::Keyword;
use crate::types::mana::ManaCost;
use crate::types::player::PlayerId;
use crate::types::zones::Zone;
use std::sync::Arc;

use super::casting_costs::CostMoveLedger;
use super::engine::{EngineError, PriorityAnnouncementFacadeAccess, PriorityPrincipal};
use super::printed_cards::restore_face_down_stash;

/// CR 702.37a + CR 702.37e: The cost paid to turn a face-down permanent face up.
/// Can be either a mana cost or a non-mana cost (e.g. Fathom Seer bounce).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum TurnFaceUpCost {
    Mana(ManaCost),
    NonMana(AbilityCost),
}

/// An engine-authored turn-face-up announcement for the Priority preflight.
/// The permanent identity remains owned by the face-down authority until the
/// Priority facade reconstructs the special-action primer.
pub(in crate::game) struct PriorityTurnFaceUpAnnouncement {
    object_id: ObjectId,
}

impl PriorityTurnFaceUpAnnouncement {
    fn new(object_id: ObjectId) -> Self {
        Self { object_id }
    }

    pub(in crate::game) fn object_id(
        &self,
        _access: &PriorityAnnouncementFacadeAccess,
    ) -> ObjectId {
        self.object_id
    }
}

/// One finite Priority outcome from the turn-face-up special-action authority.
/// `RequiresChosenX` deliberately has no action payload: mandatory progress
/// must not guess a value for a player-chosen X cost.
pub(in crate::game) enum PriorityTurnFaceUpCandidate {
    Ready(PriorityTurnFaceUpAnnouncement),
    RequiresChosenX,
}

/// Whether `player` may take the turn-face-up special action on `object_id`
/// right now, and in which shape.
///
/// The single admission authority for the action, shared by the Priority
/// preflight (which only asks "is any action available?") and by the
/// legal-action enumeration the client renders. Splitting those two would let
/// the engine's own progress gate and its offer list disagree about what a
/// player can do — which is exactly how the action came to be accepted by the
/// reducer and offered nowhere (#6732).
///
/// `turn_face_up_prepare` remains the legality and cost authority; this adds
/// the action-specific cost reduction and the affordability probe the reducer
/// would apply.
pub(crate) fn turn_face_up_offer(
    state: &GameState,
    player: PlayerId,
    object_id: ObjectId,
) -> Option<TurnFaceUpOffer> {
    // CR 702.106c + CR 116.2j: turning a hidden agenda conspiracy face up costs
    // nothing, so it never reaches the paid-cost authority below.
    if state
        .objects
        .get(&object_id)
        .is_some_and(|obj| crate::game::conspiracy::is_face_down_conspiracy_candidate(obj, player))
    {
        return Some(TurnFaceUpOffer::Ready);
    }
    let (cost_source, cost) = turn_face_up_prepare(state, object_id, player).ok()?;
    match cost {
        TurnFaceUpCost::Mana(cost) => {
            let cost = super::casting::apply_special_action_cost_reduction(
                state,
                player,
                crate::types::mana::SpecialAction::TurnFaceUp,
                cost,
            );
            super::casting::can_pay_special_action_mana_cost_after_auto_tap(
                state,
                player,
                Some(object_id),
                &cost,
                crate::types::mana::SpecialAction::TurnFaceUp,
                // Live payment carries `ManaAbilityResume::TurnFaceUp`.
                super::casting::PausedManaPayment::Resumable,
            )
            .then_some(())?;
            Some(if super::casting_costs::cost_has_x(&cost) {
                x_zero_goes_through(state, player, object_id).then_some(())?;
                TurnFaceUpOffer::RequiresChosenX(cost)
            } else {
                TurnFaceUpOffer::Ready
            })
        }
        TurnFaceUpCost::NonMana(ability_cost) => {
            let source = ObjectIncarnationRef::from_object(
                state
                    .objects
                    .get(&object_id)
                    .expect("turn_face_up_prepare guaranteed object exists"),
            );
            if super::costs::can_pay(
                state,
                player,
                object_id,
                &ability_cost,
                &super::costs::PaymentScope::TurnFaceUp {
                    source,
                    cost_source,
                },
            ) {
                Some(TurnFaceUpOffer::Ready)
            } else {
                None
            }
        }
    }
}

/// CR 107.3d: whether announcing X can lead anywhere. The affordability preview does not see
/// everything a payment does, and a prompt that no answer completes would strand an AI seat, which
/// is not offered Cancel. So the cheapest answer is run once on a copy, in a lifecycle frame of its
/// own so nothing it installs is reported by an action in progress.
fn x_zero_goes_through(state: &GameState, player: PlayerId, object_id: ObjectId) -> bool {
    let _probe = super::engine::SimulationProbeGuard::enter();
    let frame = super::lifecycle::enter_action_frame();
    super::perf_counters::record_state_clone_for_legality();
    let mut trial = state.clone();
    let accepted = handle_turn_face_up(&mut trial, player, object_id, 0, &mut Vec::new()).is_ok();
    frame.discard();
    accepted
}

/// The shape of an available turn-face-up action. `RequiresChosenX` carries
/// the reduced cost but no chosen value: CR 107.3d says the player chooses X immediately before
/// paying, so neither the progress gate nor the offer list may guess one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum TurnFaceUpOffer {
    Ready,
    RequiresChosenX(ManaCost),
}

/// Enumerates the current holder's face-up special-action outcomes in
/// battlefield order, from the shared admission authority above.
pub(in crate::game) fn priority_turn_face_up_candidates(
    state: &GameState,
    principal: &PriorityPrincipal,
) -> Vec<PriorityTurnFaceUpCandidate> {
    let player = principal.semantic_holder();
    let mut candidates: Vec<PriorityTurnFaceUpCandidate> = state
        .battlefield
        .iter()
        .copied()
        .filter_map(|object_id| {
            Some(match turn_face_up_offer(state, player, object_id)? {
                TurnFaceUpOffer::RequiresChosenX(_) => PriorityTurnFaceUpCandidate::RequiresChosenX,
                TurnFaceUpOffer::Ready => PriorityTurnFaceUpCandidate::Ready(
                    PriorityTurnFaceUpAnnouncement::new(object_id),
                ),
            })
        })
        .collect();

    // CR 702.106c / CR 116.2j / CR 905.4a: As a special action, a player may turn a
    // face-down hidden agenda conspiracy card they control in the command zone face up.
    // `turn_face_up_offer` returns Ready for eligible conspiracies (no cost, no X).
    for &object_id in &state.command_zone {
        if let Some(offer) = turn_face_up_offer(state, player, object_id) {
            candidates.push(match offer {
                TurnFaceUpOffer::RequiresChosenX(_) => PriorityTurnFaceUpCandidate::RequiresChosenX,
                TurnFaceUpOffer::Ready => PriorityTurnFaceUpCandidate::Ready(
                    PriorityTurnFaceUpAnnouncement::new(object_id),
                ),
            });
        }
    }

    candidates
}

/// An engine-authored face-down play announcement for Priority preflight. The
/// hand object and card identity remain private to the face-down authority
/// until the Priority facade reconstructs the ordinary reducer primer.
pub(in crate::game) struct PriorityPlayFaceDownAnnouncement {
    object_id: ObjectId,
    card_id: CardId,
}

impl PriorityPlayFaceDownAnnouncement {
    fn new(object_id: ObjectId, card_id: CardId) -> Self {
        Self { object_id, card_id }
    }

    pub(in crate::game) fn object_id(
        &self,
        _access: &PriorityAnnouncementFacadeAccess,
    ) -> ObjectId {
        self.object_id
    }

    pub(in crate::game) fn card_id(&self, _access: &PriorityAnnouncementFacadeAccess) -> CardId {
        self.card_id
    }
}

/// Enumerates the current active Priority holder's hand primers for the normal
/// face-down-play reducer. The shared casting feasibility predicate excludes
/// cards without morph/megamorph/disguise, cards that cannot be cast face down
/// in this window, and cards whose `{3}` face-down cast cost is unaffordable.
pub(in crate::game) fn priority_play_face_down_announcements(
    state: &GameState,
    principal: &PriorityPrincipal,
) -> Vec<PriorityPlayFaceDownAnnouncement> {
    let player = principal.semantic_holder();
    if state.active_player != player {
        return Vec::new();
    }
    state
        .players
        .iter()
        .find(|candidate| candidate.id == player)
        .into_iter()
        .flat_map(|candidate| candidate.hand.iter().copied())
        .filter_map(|object_id| {
            super::casting::face_down_cast_is_feasible(state, player, object_id).then_some(())?;
            state
                .objects
                .get(&object_id)
                .map(|object| PriorityPlayFaceDownAnnouncement::new(object_id, object.card_id))
        })
        .collect()
}

/// Stores the original characteristics of a face-down card so they can be
/// restored when the card is turned face up.
#[derive(Debug, Clone)]
pub struct FaceDownData {
    pub name: String,
    pub power: Option<i32>,
    pub toughness: Option<i32>,
    pub card_types: CardType,
    pub keywords: Vec<Keyword>,
    pub abilities: Vec<AbilityDefinition>,
    pub trigger_definitions: Vec<TriggerDefinition>,
    pub replacement_definitions: Vec<ReplacementDefinition>,
    pub static_definitions: Vec<StaticDefinition>,
    pub color: Vec<crate::types::mana::ManaColor>,
}

/// CR 708.2a: Face-down permanents have no characteristics except those
/// defined by the effect that put them face down. Manifest/morph-style face
/// down permanents default to 2/2 creatures with no name, subtypes, mana cost,
/// color, abilities, or rules text.
///
/// `profile` is the "otherwise specified by the effect" override from CR 708.2a.
/// For a `FaceDownBody::Creature` profile, power/toughness default to 2 when
/// `None`, `Creature` is always present in the core types, and any
/// `extra_core_types`/`subtypes` the effect listed are applied on top
/// (CR 205.1a); `FaceDownProfile::vanilla_2_2()` reproduces the manifest/morph
/// default. For a `FaceDownBody::Noncreature` profile (CR 708.2a sentence 2 —
/// e.g. Yedora's "It's a Forest land."), the core types come entirely from
/// `extra_core_types`, there is no implicit Creature type, and the permanent has
/// no power/toughness (CR 208.1).
pub fn apply_face_down_creature_characteristics(
    obj: &mut crate::game::game_object::GameObject,
    profile: &crate::types::ability::FaceDownProfile,
) {
    // CR 708.2: turning face down changes this same permanent's characteristics;
    // carry its still-live resolution effects across the rebaseline.
    let carried_live_replacements = obj.replacement_definitions.clone();
    obj.face_down = true;
    obj.name = String::new();
    obj.base_name = String::new();
    // CR 708.2a + CR 205.1a: assemble the face-down core-type set. A creature
    // body (morph/manifest default, CR 708.2a sentence 1) always carries the
    // Creature core type with the effect's extra types layered on top. A
    // non-creature body (CR 708.2a sentence 2 — "It's a Forest land.") takes its
    // core types entirely from the effect, with no implicit Creature.
    let mut core_types = match profile.body {
        FaceDownBody::Creature => vec![CoreType::Creature],
        FaceDownBody::Noncreature => Vec::new(),
    };
    for ct in &profile.extra_core_types {
        if !core_types.contains(ct) {
            core_types.push(*ct);
        }
    }
    // CR 208.1 + CR 708.2a: only a creature body has power/toughness — it
    // defaults to 2/2 unless the effect specifies otherwise. A non-creature
    // body (a Forest land) has no power/toughness.
    let (power, toughness) = match profile.body {
        FaceDownBody::Creature => (
            Some(profile.power.unwrap_or(2)),
            Some(profile.toughness.unwrap_or(2)),
        ),
        FaceDownBody::Noncreature => (profile.power, profile.toughness),
    };
    obj.set_power(power);
    obj.set_toughness(toughness);
    obj.set_copiable_base_power(power);
    obj.set_copiable_base_toughness(toughness);
    obj.set_layer_base_power(power);
    obj.set_layer_base_toughness(toughness);
    obj.card_types = CardType {
        supertypes: vec![],
        core_types,
        subtypes: profile.subtypes.clone(),
    };
    obj.base_card_types = obj.card_types.clone();
    obj.mana_cost = ManaCost::NoCost;
    obj.base_mana_cost = ManaCost::NoCost;
    // CR 701.58a: A cloaked permanent enters with ward {2}; plain manifest/morph
    // grants no keywords. The ward rides the face-down state and is replaced by
    // the real card's keywords when the card is turned face up.
    let face_down_keywords: Vec<Keyword> = match &profile.ward {
        Some(cost) => vec![Keyword::Ward(cost.clone())],
        None => Vec::new(),
    };
    obj.keywords = face_down_keywords.clone();
    obj.base_keywords = face_down_keywords;
    obj.abilities = Arc::new(Vec::new());
    obj.base_abilities = Arc::new(Vec::new());
    obj.clear_trigger_base_definitions();
    obj.base_replacement_definitions = Arc::new(Vec::new());
    obj.replacement_definitions =
        crate::game::game_object::reseed_replacements_carrying_resolution_effects(
            &carried_live_replacements,
            &obj.base_replacement_definitions,
        );
    obj.static_definitions = crate::types::definitions::Definitions::default();
    obj.static_grant_timestamps.clear();
    obj.base_static_definitions = Arc::new(Vec::new());
    obj.color = Vec::new();
    obj.base_color = Vec::new();
    // CR 708.2a: A face-down permanent has no name or printed identity. Clear
    // both the live and baseline display pointer so the layer reset cannot
    // restore the real card's art onto the face-down 2/2. The real ref is
    // preserved in `back_face` by `snapshot_object_face` and restored by
    // `turn_face_up` → `apply_back_face_to_object`.
    obj.printed_ref = None;
    obj.base_printed_ref = None;
    // CR 708.2a + CR 708.3 + CR 708.4: the face-down object has no printed identity, so it
    // forgets the physical card's printing as well, for good (a turn-up restores the face from
    // `back_face`, which carries none).
    obj.conceal_printing();
    // CR 708.2a + CR 306.5b + CR 310.4b: a face-down permanent is a 2/2
    // creature — it has no loyalty or defense characteristic. Blanking here
    // keeps `intrinsic_etb_counters` from seeding loyalty/defense counters on
    // a face-down entry and keeps the loyalty/defense displays dark (a badge
    // on a face-down 2/2 would leak that the card is a planeswalker). The
    // `base_*` twins must blank too: the layer reset writes them back into the
    // live fields on every evaluation. The real values are preserved in
    // `back_face` (snapshotted BEFORE this runs) and restored on turn-up.
    obj.set_loyalty(None);
    obj.base_loyalty = None;
    obj.printed_loyalty = None;
    obj.base_printed_loyalty = None;
    obj.set_defense(None);
    obj.base_defense = None;
    // Face-down install rewrites the printed base: restore the derived art
    // baseline (a face-down token renders its face-down body, never the
    // face-up descriptor it carried before).
    obj.restore_token_art_baseline();
}

/// CR 702.37a: A face-down permanent is a 2/2 creature with no name, mana cost, creature types, or abilities.
///
/// Moves the card from hand to battlefield with `face_down = true`, overriding
/// its characteristics to be a vanilla 2/2 creature. The original characteristics
/// are preserved in `back_face` so they can be restored by `turn_face_up`.
pub fn play_face_down(
    state: &mut GameState,
    player: PlayerId,
    object_id: ObjectId,
    events: &mut Vec<GameEvent>,
) -> Result<(), EngineError> {
    let obj = state
        .objects
        .get(&object_id)
        .ok_or_else(|| EngineError::InvalidAction("Object not found".to_string()))?;

    if obj.controller != player {
        return Err(EngineError::InvalidAction(
            "You don't control this card".to_string(),
        ));
    }

    if obj.zone != Zone::Hand {
        return Err(EngineError::InvalidAction(
            "Card is not in hand".to_string(),
        ));
    }

    // CR 708.3 + CR 614.1c: route the face-down battlefield entry through the
    // zone-change pipeline. The delivery tail applies the face-down 2/2 profile
    // (snapshot the real face into `back_face`, overwrite with the vanilla 2/2 —
    // CR 708.2a) AND seeds enters-with-counters statics ("creatures you control
    // enter with an additional +1/+1 counter" — Hardened Scales class), which
    // the raw `move_to_zone` + manual override skipped entirely. CR 708.3: the
    // permanent is turned face down BEFORE it enters, so the tail does this
    // before the ETB-counter/trigger blocks — the manual post-move override is
    // dropped (the tail is the single authority, mirroring `manifest_card` and
    // change_zone's face-down path).
    //
    // CR 616.1: a battlefield-entry pause IS reachable here — two co-played
    // external enter tap-state `Moved` effects writing in *opposite* directions
    // (one enters tapped, one enters untapped — the Frozen Aether + Spelunking
    // class) are last-applied-wins, a material CR 616.1e/f collision that
    // surfaces an ordering prompt (see
    // `paused_face_down_morph_entry_resumes_face_down`). (Two same-direction
    // writes are idempotent and commute without a prompt — see replacement.rs
    // `CommuteClass::EnterTapped`/`EnterUntapped`.) The bail is correct
    // and complete: the face-down profile rides the parked event, and the
    // resume path (`engine_replacement::handle_replacement_choice`'s ZoneChange
    // arm) applies it through the shared CR 708.3 helper
    // (`zone_pipeline::apply_face_down_entry_profile`), so the entry resumes
    // face down with nothing left for this helper to do.
    match super::zone_pipeline::move_object(
        state,
        super::zone_pipeline::ZoneMoveRequest::effect(object_id, Zone::Battlefield, object_id)
            .face_down(crate::types::ability::FaceDownProfile::vanilla_2_2()),
        events,
    ) {
        super::zone_pipeline::ZoneMoveResult::Done => Ok(()),
        super::zone_pipeline::ZoneMoveResult::NeedsChoice(_)
        | super::zone_pipeline::ZoneMoveResult::NeedsAuraAttachmentChoice => Ok(()),
    }
}

/// CR 116.2b + CR 708.7: True when an active `CantBeTurnedFaceUp` static
/// prohibits turning `object_id` face up. Each such static's affected filter is
/// resolved from its source controller, so Karlov Watchdog's "permanents your
/// opponents control" (`controller: Opponent`) scopes to the watchdog
/// controller's opponents. The timing window ("during your turn") rides on the
/// static's `condition`, already applied by `battlefield_active_statics`.
pub(crate) fn is_blocked_by_cant_be_turned_face_up(state: &GameState, object_id: ObjectId) -> bool {
    use crate::types::statics::StaticMode;
    for (source, def) in super::functioning_abilities::battlefield_active_statics(state) {
        if !matches!(def.mode, StaticMode::CantBeTurnedFaceUp) {
            continue;
        }
        let Some(filter) = def.affected.as_ref() else {
            continue;
        };
        let ctx = super::filter::FilterContext::from_source(state, source.id);
        if super::filter::matches_target_filter(state, object_id, filter, &ctx) {
            return true;
        }
    }
    false
}

/// CR 702.37e / CR 702.168d / CR 701.40b: Validate a turn-face-up special action
/// and derive the mana cost that must be paid before the permanent is flipped.
///
/// Shared front half of [`turn_face_up`]: checks controller, face-down state,
/// battlefield zone, and the `CantBeTurnedFaceUp` static (CR 116.2b + CR 708.7),
/// then extracts the cost to pay:
/// - a morph/megamorph/disguise keyword's stored cost (CR 702.37e / CR 702.168d), or
/// - a manifested creature card's mana cost (CR 701.40b).
///
/// CR 701.40b: a face-down permanent that is neither (no morph/disguise cost and
/// not a creature card) can't be turned face up this way — returns `Err`.
///
/// Kept separate from the commit half so the paid `GameAction::TurnFaceUp`
/// special-action handler can charge the returned cost through
/// `pay_special_action_mana_cost_with_resume` before `turn_face_up` flips the
/// permanent, while the free direct callers (grant path, tests) reuse the same
/// guards.
use crate::types::ability::TurnUpCostSource;

pub(crate) fn turn_face_up_prepare(
    state: &GameState,
    object_id: ObjectId,
    player: PlayerId,
) -> Result<(TurnUpCostSource, TurnFaceUpCost), EngineError> {
    let obj = state
        .objects
        .get(&object_id)
        .ok_or_else(|| EngineError::InvalidAction("Object not found".to_string()))?;

    if obj.controller != player {
        return Err(EngineError::InvalidAction(
            "You don't control this permanent".to_string(),
        ));
    }

    if !obj.face_down {
        return Err(EngineError::InvalidAction(
            "Permanent is not face down".to_string(),
        ));
    }

    if obj.zone != Zone::Battlefield {
        return Err(EngineError::InvalidAction(
            "Object is not on the battlefield".to_string(),
        ));
    }

    // CR 116.2b + CR 708.7: a `CantBeTurnedFaceUp` static prohibits turning the
    // matched permanents face up (Karlov Watchdog: "Permanents your opponents
    // control can't be turned face up during your turn"). The static's timing
    // window rides on its `condition` (already gated by `battlefield_active_statics`)
    // and the affected permanents on its `affected` filter, resolved from the
    // static's source controller.
    if is_blocked_by_cant_be_turned_face_up(state, object_id) {
        return Err(EngineError::InvalidAction(
            "This permanent can't be turned face up right now".to_string(),
        ));
    }

    let back_face = obj
        .back_face
        .as_ref()
        .ok_or_else(|| EngineError::InvalidAction("No stored face data".to_string()))?;

    // CR 702.37e / CR 702.168d: the morph/megamorph/disguise cost is the cost
    // paid to turn the permanent face up. CR 701.40b: a manifested creature card
    // is turned up by paying its mana cost; a non-creature or no-mana-cost
    // manifest can't be turned up this way. The FIRST matching source wins and
    // is REPORTED alongside the cost: CR 702.37b's counter rider applies only
    // when the SELECTED source is megamorph's, so a face that carries both a
    // morph and a megamorph keyword pays (and is classified by) the first one.
    back_face
        .keywords
        .iter()
        .find_map(|k| match k {
            Keyword::Morph(crate::types::keywords::MorphCost::Mana(c)) => {
                Some((TurnUpCostSource::Morph, TurnFaceUpCost::Mana(c.clone())))
            }
            Keyword::Morph(crate::types::keywords::MorphCost::NonMana(c)) => match c {
                AbilityCost::Mana { cost } => {
                    Some((TurnUpCostSource::Morph, TurnFaceUpCost::Mana(cost.clone())))
                }
                _ => Some((TurnUpCostSource::Morph, TurnFaceUpCost::NonMana(c.clone()))),
            },
            Keyword::Megamorph(c) => {
                Some((TurnUpCostSource::Megamorph, TurnFaceUpCost::Mana(c.clone())))
            }
            Keyword::Disguise(crate::types::keywords::DisguiseCost::Mana(c)) => {
                Some((TurnUpCostSource::Disguise, TurnFaceUpCost::Mana(c.clone())))
            }
            Keyword::Disguise(crate::types::keywords::DisguiseCost::Reduced {
                cost,
                reduction,
            }) => {
                let condition_met = reduction.condition.as_ref().is_none_or(|condition| {
                    crate::game::restrictions::evaluate_condition(
                        state, player, object_id, condition,
                    )
                });
                let count = if condition_met {
                    crate::game::quantity::resolve_quantity(
                        state,
                        &reduction.count,
                        player,
                        object_id,
                    )
                    .max(0) as u32
                } else {
                    0
                };
                let mut cost = cost.clone();
                if let ManaCost::Cost { generic, .. } = &mut cost {
                    *generic = generic.saturating_sub(reduction.amount_per.saturating_mul(count));
                }
                Some((TurnUpCostSource::Disguise, TurnFaceUpCost::Mana(cost)))
            }
            _ => None,
        })
        .or_else(|| {
            if back_face
                .card_types
                .core_types
                .contains(&CoreType::Creature)
                && !matches!(back_face.mana_cost, ManaCost::NoCost)
            {
                Some((
                    TurnUpCostSource::ManifestManaCost,
                    TurnFaceUpCost::Mana(back_face.mana_cost.clone()),
                ))
            } else {
                None
            }
        })
        .ok_or_else(|| {
            EngineError::InvalidAction("Card cannot be turned face up (no morph cost)".to_string())
        })
}

/// CR 107.3d + CR 702.37e / CR 702.168d: request X privately, without
/// paying or revealing the permanent. The answer takes the special action.
pub(super) fn begin_turn_face_up(
    state: &GameState,
    player: PlayerId,
    object_id: ObjectId,
) -> Result<WaitingFor, EngineError> {
    let Some(TurnFaceUpOffer::RequiresChosenX(base_cost)) =
        turn_face_up_offer(state, player, object_id)
    else {
        return Err(EngineError::InvalidAction(
            "No payable turn-face-up X cost".to_string(),
        ));
    };
    // CR 106.6 + CR 118.3: `max_x_value` is an arithmetic ceiling that counts mana a special
    // action may not spend, so the published maximum is the largest X the turn-up payment preview
    // itself accepts. Payability only falls as X rises.
    let max = super::casting_costs::largest_x_satisfying_at_most(
        super::casting_costs::max_x_value(state, player, &base_cost, None),
        |x| {
            let mut cost = base_cost.clone();
            cost.concretize_x(x);
            super::casting::can_pay_special_action_mana_cost_after_auto_tap(
                state,
                player,
                Some(object_id),
                &cost,
                crate::types::mana::SpecialAction::TurnFaceUp,
                super::casting::PausedManaPayment::Resumable,
            )
        },
    );
    Ok(WaitingFor::PayAmountChoice {
        player,
        min: 0,
        max,
        resource: PayableResource::Mana {
            base_cost,
            composition: ManaAmountComposition::ConcretizeX,
            turn_face_up: Some(ObjectIncarnationRef::from_object(
                &state.objects[&object_id],
            )),
        },
        accumulated: 0,
        source_id: object_id,
        pending_mana_ability: None,
    })
}

/// CR 116.2b + CR 702.37e / CR 702.168d / CR 701.40b: take the turn-face-up
/// special action — derive its cost, announce CR 107.3d's `{X}`, pay, and flip.
///
/// Single authority for the action, shared by the `GameAction::TurnFaceUp`
/// reducer arm and by the CR 616.1 resume below, so the two cannot drift about
/// what was paid or what X was announced.
///
/// A paused payment is a real outcome, not an error:
/// `pay_special_action_mana_cost_with_resume` returns `Paused` when an
/// auto-tapped mana source's own cost surfaces a replacement choice
/// (CR 605.3b + CR 616.1) or a pre-spend echo choice. The permanent stays face
/// down and the prompt is returned; [`resume_turn_face_up_payment`] finishes the
/// action once the choice is answered.
pub(crate) fn handle_turn_face_up(
    state: &mut GameState,
    player: PlayerId,
    object_id: ObjectId,
    announced_x: u32,
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    // CR 702.106c / CR 116.2j / CR 905.4a: Special action to turn face-down hidden agenda conspiracy in command zone face up.
    if let Some(obj) = state.objects.get(&object_id) {
        if obj.zone == Zone::Command && crate::game::conspiracy::is_conspiracy(obj) {
            if !crate::game::conspiracy::is_face_down_conspiracy_candidate(obj, player) {
                return Err(EngineError::InvalidAction(
                    "You don't control this face-down conspiracy".to_string(),
                ));
            }
            if announced_x != 0 {
                return Err(EngineError::InvalidAction(
                    "Turning a conspiracy face up has no X cost".to_string(),
                ));
            }
            if !crate::game::conspiracy::turn_hidden_agenda_face_up(
                state, object_id, player, events,
            ) {
                return Err(EngineError::InvalidAction(
                    "Failed to turn conspiracy face up".to_string(),
                ));
            }
            let (incarnation, zone) = state
                .objects
                .get(&object_id)
                .map(|obj| (Some(obj.incarnation), Some(obj.zone)))
                .unwrap_or((None, None));
            events.push(GameEvent::TurnedFaceUp {
                object_id,
                incarnation,
                zone,
            });
            return Ok(WaitingFor::Priority { player });
        }
    }

    // CR 116.2b: `turn_face_up_prepare` is the single legality and cost
    // authority, shared with the Priority offer enumeration.
    let (cost_source, cost) = turn_face_up_prepare(state, object_id, player)?;
    let source = ObjectIncarnationRef::from_object(
        state
            .objects
            .get(&object_id)
            .expect("turn_face_up_prepare guaranteed object exists"),
    );
    match cost {
        TurnFaceUpCost::Mana(cost) => {
            let mut cost = super::casting::apply_special_action_cost_reduction(
                state,
                player,
                crate::types::mana::SpecialAction::TurnFaceUp,
                cost,
            );

            // CR 107.3d: "If a cost associated with a special action, such as a suspend
            // cost or a morph cost, has an {X} … in it, the value of X is chosen by the
            // player taking the special action immediately before they pay that cost."
            // The announcement happens HERE — inside the action, with no priority window
            // between choosing X and paying it, exactly as the rule describes.
            //
            // Warbreak Trumpeter (Morph {X}{X}{R}), Bane of the Living (Morph {X}{B}{B})
            // and Aurelia's Vindicator (Disguise {X}{3}{W}) are the live faces.
            let has_x = super::casting_costs::cost_has_x(&cost);
            if has_x {
                // CR 118.3: a player can't announce an X they cannot pay for. The cap is
                // computed with `object_id: None` deliberately — this is a SPECIAL
                // ACTION, not a cast, so cast-time cost modifiers and floors must not
                // apply (the special-action reduction was already applied above).
                let max_x = super::casting_costs::max_x_value(state, player, &cost, None);
                if announced_x > max_x {
                    return Err(EngineError::InvalidAction(format!(
                        "X={announced_x} exceeds the maximum payable value of {max_x} for this \
                         turn-face-up cost"
                    )));
                }
                // CR 107.1b + CR 601.2f: each `{X}` shard becomes `announced_x` generic,
                // so Warbreak Trumpeter's `{X}{X}{R}` costs 2X + {R}. Without this the X
                // shards reach mana payment unresolved and are dropped — the permanent
                // flips for its non-X remainder alone.
                cost.concretize_x(announced_x);
            } else if announced_x != 0 {
                // A cost with no {X} admits no choice: CR 107.3d only grants one "if a
                // cost … has an {X} … in it". Reject rather than silently ignore, so a
                // client bug cannot masquerade as a legal flip.
                return Err(EngineError::InvalidAction(
                    "This permanent's turn-face-up cost has no {X}, so X must be 0".to_string(),
                ));
            }

            let announced_x = has_x.then_some(announced_x);
            match pay_turn_face_up_cost(
                state,
                player,
                source,
                &cost,
                cost_source,
                announced_x,
                events,
            )? {
                super::casting::SpecialActionManaPayment::Paid => finish_paid_turn_face_up(
                    state,
                    player,
                    source,
                    cost_source,
                    announced_x,
                    events,
                ),
                // The permanent is still face down and nothing has been committed: the
                // mana source's replacement choice owns the window now.
                super::casting::SpecialActionManaPayment::Paused => Ok(state.waiting_for.clone()),
            }
        }
        TurnFaceUpCost::NonMana(ability_cost) => {
            if announced_x != 0 {
                return Err(EngineError::InvalidAction(
                    "This permanent's turn-face-up cost has no {X}, so X must be 0".to_string(),
                ));
            }
            if !crate::types::keywords::is_ability_cost_supported_for_morph(&ability_cost) {
                return Err(EngineError::InvalidAction(
                    "Unsupported non-mana turn-face-up cost".to_string(),
                ));
            }
            super::visibility::snapshot_foreign_library_tops(
                state,
                player,
                crate::types::game_state::ForeignLibraryLookAction::Special(
                    crate::types::mana::SpecialAction::TurnFaceUp,
                ),
            );
            super::costs::pay_ability_cost_for_turn_face_up(
                state,
                player,
                source,
                cost_source,
                &ability_cost,
                events,
            )
        }
    }
}

/// Helper that either chains to the next sub-cost or completes the turn face up.
pub(crate) fn finish_or_continue_turn_face_up(
    state: &mut GameState,
    player: PlayerId,
    source: ObjectIncarnationRef,
    cost_source: TurnUpCostSource,
    remaining_cost: Option<Box<AbilityCost>>,
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    if let Some(next_cost) = remaining_cost {
        super::costs::pay_ability_cost_for_turn_face_up(
            state,
            player,
            source,
            cost_source,
            &next_cost,
            events,
        )
    } else {
        finish_paid_turn_face_up(state, player, source, cost_source, None, events)
    }
}

/// CR 702.37e + CR 118.1: Pay one object of a turn-face-up cost move (return to
/// hand, discard, or sacrifice). Single authority for both the initial selection
/// and the post-replacement-choice resume loop. Returns the player who must make
/// a replacement choice when the move pauses, `None` when it completed.
fn pay_turn_face_up_cost_object(
    state: &mut GameState,
    player: PlayerId,
    source: ObjectIncarnationRef,
    move_kind: TurnFaceUpMoveKind,
    id: ObjectId,
    events: &mut Vec<GameEvent>,
) -> Result<Option<PlayerId>, EngineError> {
    match move_kind {
        TurnFaceUpMoveKind::ReturnToHand => {
            match crate::game::zone_pipeline::move_object(
                state,
                crate::game::zone_pipeline::ZoneMoveRequest::cost(id, Zone::Hand, source.object_id),
                events,
            ) {
                crate::game::zone_pipeline::ZoneMoveResult::Done => Ok(None),
                crate::game::zone_pipeline::ZoneMoveResult::NeedsChoice(choice_player) => {
                    Ok(Some(choice_player))
                }
                crate::game::zone_pipeline::ZoneMoveResult::NeedsAuraAttachmentChoice => {
                    unreachable!("a cost move to Hand cannot require Aura attachment")
                }
            }
        }
        TurnFaceUpMoveKind::Discard => {
            match super::effects::discard::discard_as_cost_with_source(
                state,
                id,
                player,
                Some(source.object_id),
                events,
            ) {
                super::effects::discard::DiscardOutcome::Complete => Ok(None),
                super::effects::discard::DiscardOutcome::NeedsReplacementChoice(choice_player) => {
                    Ok(Some(choice_player))
                }
            }
        }
        // CR 701.21a: Sacrifice is attributed to the sacrificing player, not a source
        // object; `sacrifice_permanent` takes no source, matching every other
        // sacrifice-as-cost payment path (`costs.rs`, `casting_costs.rs`).
        TurnFaceUpMoveKind::Sacrifice => {
            match super::sacrifice::sacrifice_permanent(state, id, player, events)? {
                super::sacrifice::SacrificeOutcome::Complete => Ok(None),
                super::sacrifice::SacrificeOutcome::NeedsReplacementChoice(choice_player) => {
                    Ok(Some(choice_player))
                }
                // CR 118.3: a mid-payment bar on the chosen victim fails the
                // turn-face-up cost instead of recording an unsacrificed
                // permanent as paid.
                super::sacrifice::SacrificeOutcome::Prohibited => {
                    Err(EngineError::ActionNotAllowed(
                        "Cannot sacrifice this permanent as a cost".to_string(),
                    ))
                }
            }
        }
    }
}

/// CR 702.37e + CR 118.1 + CR 118.3: Handle player selection of cards/permanents
/// to pay a turn-face-up non-mana cost (return to hand, discard, sacrifice, reveal).
#[allow(clippy::too_many_arguments)]
pub(crate) fn handle_turn_face_up_cost_selection(
    state: &mut GameState,
    player: PlayerId,
    kind: &crate::types::game_state::PayCostKind,
    choices: &[ObjectId],
    count: usize,
    chosen: &[ObjectId],
    source: ObjectIncarnationRef,
    cost_source: TurnUpCostSource,
    remaining_cost: Option<Box<AbilityCost>>,
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    if chosen.len() != count {
        return Err(EngineError::InvalidAction(format!(
            "Must choose exactly {} permanent(s)/card(s)",
            count
        )));
    }
    // CR 118.1 + CR 118.3 + CR 702.37e: Multi-object cost payment requires distinct IDs
    let mut seen = std::collections::HashSet::new();
    for &id in chosen.iter() {
        if !seen.insert(id) {
            return Err(EngineError::InvalidAction(
                "Selected cards/permanents must be distinct".into(),
            ));
        }
        if !choices.contains(&id) {
            return Err(EngineError::InvalidAction(
                "Selected card or permanent is not eligible".to_string(),
            ));
        }
    }
    let move_kind = match kind {
        crate::types::game_state::PayCostKind::ReturnToHand => TurnFaceUpMoveKind::ReturnToHand,
        crate::types::game_state::PayCostKind::Discard => TurnFaceUpMoveKind::Discard,
        crate::types::game_state::PayCostKind::Sacrifice => TurnFaceUpMoveKind::Sacrifice,
        crate::types::game_state::PayCostKind::Reveal { shared_quality } => {
            // CR 701.20a: Enforce the reveal leg's shared-quality constraint.
            if let Some(quality) = shared_quality {
                if !super::cost_payability::cards_share_quality(state, chosen, quality) {
                    return Err(EngineError::InvalidAction(format!(
                        "Revealed cards must share a {quality:?}"
                    )));
                }
            }
            let revealed_names = chosen
                .iter()
                .filter_map(|id| state.objects.get(id).map(|o| o.name.clone()))
                .collect();
            events.push(GameEvent::CardsRevealed {
                player,
                occurrences: state.disclosed_occurrences(chosen),
                card_ids: chosen.to_vec(),
                card_names: revealed_names,
            });
            return finish_or_continue_turn_face_up(
                state,
                player,
                source,
                cost_source,
                remaining_cost,
                events,
            );
        }
        crate::types::game_state::PayCostKind::ExileFromZone { .. }
        | crate::types::game_state::PayCostKind::ExilePermanent { .. }
        | crate::types::game_state::PayCostKind::UnattachFrom { .. }
        | crate::types::game_state::PayCostKind::ExileMaterials { .. }
        | crate::types::game_state::PayCostKind::ExileAggregate { .. }
        | crate::types::game_state::PayCostKind::RemoveCounter { .. }
        | crate::types::game_state::PayCostKind::TapCreatures { .. }
        | crate::types::game_state::PayCostKind::Behold { .. }
        | crate::types::game_state::PayCostKind::ExileFromManaZone { .. } => {
            return Err(EngineError::InvalidAction(
                "Cost kind cannot resume a turn-face-up PayCost".into(),
            ));
        }
    };
    // CR 702.37e + CR 118.3: the selected objects move together as one cost
    // component through the shared turn-face-up move loop.
    let cost_event_start = events.len();
    move_turn_face_up_cost_objects(
        state,
        TurnFaceUpCostMoveRequest {
            player,
            source,
            cost_source,
            move_kind,
            chosen: chosen.to_vec(),
            start_at_index: 0,
            remaining_cost,
        },
        CostMoveLedger::default(),
        cost_event_start,
        events,
    )
}

/// CR 702.37e + CR 614.6 + CR 616.1: Resume paying a turn-face-up cost move
/// after a replacement choice settles.
pub(crate) fn resume_turn_face_up_cost_move(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
    action_event_start: Option<usize>,
) -> Result<WaitingFor, EngineError> {
    let Some(PendingCostMoveResume::TurnFaceUpCostMove {
        player,
        source,
        cost_source,
        move_kind,
        chosen,
        paused_at_index,
        remaining_cost,
        deferred_cost_events,
        departure_record_indices,
        departure_snapshots,
    }) = state.pending_cost_move_resume.take()
    else {
        return Ok(state.waiting_for.clone());
    };

    let cost_event_start = action_event_start.unwrap_or(events.len());
    move_turn_face_up_cost_objects(
        state,
        TurnFaceUpCostMoveRequest {
            player,
            source,
            cost_source,
            move_kind,
            chosen,
            start_at_index: paused_at_index + 1,
            remaining_cost,
        },
        CostMoveLedger::resumed(
            deferred_cost_events,
            departure_record_indices,
            departure_snapshots,
        ),
        cost_event_start,
        events,
    )
}

/// One turn-face-up cost move: the selected objects and where the payment
/// continues once they have all moved.
pub(crate) struct TurnFaceUpCostMoveRequest {
    pub(crate) player: PlayerId,
    pub(crate) source: ObjectIncarnationRef,
    pub(crate) cost_source: TurnUpCostSource,
    pub(crate) move_kind: TurnFaceUpMoveKind,
    pub(crate) chosen: Vec<ObjectId>,
    pub(crate) start_at_index: usize,
    pub(crate) remaining_cost: Option<Box<AbilityCost>>,
}

/// CR 702.37e + CR 118.3 + CR 616.1: Move `chosen[start_at_index..]` as one
/// turn-face-up cost component. A move that parks for a replacement choice
/// leaves a `TurnFaceUpCostMove` root holding the departure `ledger`; the
/// payment continues once every selected object has moved.
///
/// CR 603.2c + CR 603.10a: the selected objects move simultaneously, so the
/// shared `CostMoveLedger` withholds a paused fragment's events while a
/// departure group can still form and settles the whole group once, so a
/// "one or more creatures die" observer (Chainsaw) triggers once for the
/// payment however many replacement choices interrupt it.
pub(crate) fn move_turn_face_up_cost_objects(
    state: &mut GameState,
    request: TurnFaceUpCostMoveRequest,
    mut ledger: CostMoveLedger,
    cost_event_start: usize,
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    let TurnFaceUpCostMoveRequest {
        player,
        source,
        cost_source,
        move_kind,
        chosen,
        start_at_index,
        remaining_cost,
    } = request;
    if start_at_index == 0 {
        ledger.capture_departures(state, &chosen);
    }
    for (index, &object_id) in chosen.iter().enumerate().skip(start_at_index) {
        let Some(choice_player) = crate::game::zones::with_departure_snapshot(
            state,
            ledger.departure_snapshots(),
            object_id,
            |state| {
                pay_turn_face_up_cost_object(state, player, source, move_kind, object_id, events)
            },
        )?
        else {
            continue;
        };
        let withhold = ledger.retain_paused_fragment(state, &events[cost_event_start..], &chosen);
        let (deferred_cost_events, departure_record_indices, departure_snapshots) =
            ledger.into_parts();
        state.pending_cost_move_resume = Some(PendingCostMoveResume::TurnFaceUpCostMove {
            player,
            source,
            cost_source,
            move_kind,
            chosen,
            paused_at_index: index,
            remaining_cost,
            deferred_cost_events,
            departure_record_indices,
            departure_snapshots,
        });
        if state.pending_replacement.is_some() {
            super::costs::pause_cost_payment_for_replacement_choice(state, choice_player);
        }
        if !withhold {
            // CR 603.2 + CR 603.3b: No departure group can still form, so retain
            // this fragment's ordinary cost-move observers across the
            // interactive pause until priority can drain them.
            crate::game::triggers::park_observer_triggers_if_paused(
                state,
                events,
                cost_event_start,
            );
        }
        return Ok(state.waiting_for.clone());
    }

    ledger.settle(state, None, &chosen, events, cost_event_start);
    finish_or_continue_turn_face_up(state, player, source, cost_source, remaining_cost, events)
}

/// CR 116.2b + CR 106.6: pay the already-derived turn-face-up cost through
/// `PaymentContext::SpecialAction(TurnFaceUp)`, so spend-restricted mana ("only
/// to turn permanents face up" — Overgrown Zealot, Tin Street Gossip) is
/// eligible here while other-context mana is rejected.
pub(crate) fn pay_turn_face_up_cost(
    state: &mut GameState,
    player: PlayerId,
    source: ObjectIncarnationRef,
    cost: &ManaCost,
    cost_source: TurnUpCostSource,
    announced_x: Option<u32>,
    events: &mut Vec<GameEvent>,
) -> Result<super::casting::SpecialActionManaPayment, EngineError> {
    let resume = crate::types::game_state::ManaAbilityResume::TurnFaceUp {
        player,
        source,
        cost: cost.clone(),
        announced_x,
        cost_source,
    };
    super::casting::pay_special_action_mana_cost_with_resume(
        state,
        player,
        Some(source.object_id),
        cost,
        crate::types::mana::SpecialAction::TurnFaceUp,
        Some(&resume),
        events,
    )
}

/// CR 605.3b + CR 616.1: finish a turn-face-up whose mana-source cost paused.
/// `cost` was locked at initiation, so this must not re-derive it against a
/// board that changed while the replacement choice was pending.
pub(crate) fn resume_turn_face_up_payment(
    state: &mut GameState,
    player: PlayerId,
    source: ObjectIncarnationRef,
    cost: ManaCost,
    cost_source: TurnUpCostSource,
    announced_x: Option<u32>,
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    // The locked cost already had CR 107.3d's `{X}` concretized, so its shards
    // no longer say X. Keep the pre-concretization fact separately: X=0 is a
    // real announcement and must still bind to the resulting trigger.
    match pay_turn_face_up_cost(
        state,
        player,
        source,
        &cost,
        cost_source,
        announced_x,
        events,
    )? {
        super::casting::SpecialActionManaPayment::Paid => {
            finish_paid_turn_face_up(state, player, source, cost_source, announced_x, events)
        }
        super::casting::SpecialActionManaPayment::Paused => Ok(state.waiting_for.clone()),
    }
}

/// CR 702.37e: commit the flip, and only once the whole payment has succeeded.
pub(crate) fn finish_paid_turn_face_up(
    state: &mut GameState,
    player: PlayerId,
    source: ObjectIncarnationRef,
    cost_source: TurnUpCostSource,
    announced_x: Option<u32>,
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    // CR 116.3 + CR 117.4: payment completes the special action even if
    // paying moved its source. A replacement during the flip may pause here.
    super::priority::clear_priority_passes(state);
    super::triggers::preserve_trigger_construction_priority_recipient(state, player);
    // CR 400.7: A paused payment saved before turn-face-up carried an incarnation
    // deserializes with `LEGACY_INCARNATION`, which names no live object. That pause
    // was keyed by `ObjectId` alone, so bind it to the live object's current
    // incarnation rather than silently dropping a payment that was already made.
    let source = if source.incarnation == LEGACY_INCARNATION {
        state
            .objects
            .get(&source.object_id)
            .map_or(source, ObjectIncarnationRef::from_object)
    } else {
        source
    };
    // CR 702.37e + CR 400.7 + CR 101.3: If the permanent left the battlefield during
    // cost payment (e.g. returned itself to hand via Raven Guild Initiate + Maskwood Nexus),
    // it became a new object and the instruction to turn it face up is ignored.
    // Costs were already paid, so settle cleanly at Priority without flipping.
    let original_still_on_battlefield = state
        .objects
        .get(&source.object_id)
        .is_some_and(|obj| obj.incarnation == source.incarnation && obj.zone == Zone::Battlefield);
    if !original_still_on_battlefield {
        state.set_waiting_for(WaitingFor::Priority { player });
        return Ok(state.waiting_for.clone());
    }

    // CR 702.37f (morph) / CR 702.168e (disguise): "If a permanent's morph cost
    // includes X, other abilities of that permanent may also refer to X. The
    // value of X in those abilities is equal to the value of X chosen as the
    // morph special action was taken." Publish the announced X on the
    // source-keyed carrier BEFORE the flip emits `TurnedFaceUp`, so
    // `triggers::build_triggered_ability` — the single trigger-instantiation
    // authority — stamps it onto the turn-face-up trigger's `chosen_x`.
    //
    // The stamp must land at INSTANTIATION, not resolution: Aurelia's Vindicator
    // spends its X in `multi_target.max` ("exile up to X other target
    // creatures"), which is consumed during target selection, before the trigger
    // ever resolves.
    //
    // Published only when the cost actually HAS an {X} (CR 107.3d grants a
    // choice only then). A no-X flip leaves the carrier untouched rather than
    // clobbering it with `Some((.., 0))`: an unrelated activated ability of
    // ANOTHER object may be on the stack with its own announced X in flight, and
    // that value must survive. The carrier is cleared at the start of the next
    // `resolve_top`, so this publication cannot outlive the trigger it is for.
    if let Some(announced_x) = announced_x {
        state.announced_source_x = Some((source.object_id, announced_x));
    }

    // CR 614.1e + CR 708.11 + CR 616.1: the "As ~ is turned face up" replacement
    // pipeline inside `turn_face_up` resolves its execute through
    // `resolve_ability_chain`, which can install an interactive `WaitingFor`
    // (measured: two materially-ordered counter-addition replacements turn the
    // execute's `AddCounter` into a CR 616.1 ordering prompt). Seed the settled
    // outcome FIRST, then hand back whatever the pipeline left: `Priority` when
    // nothing interfered, the live choice when something did. Seeding also
    // covers the paused-payment resume route, where `state.waiting_for` still
    // holds the mana source's just-answered replacement prompt — returning THAT
    // would resurrect a dead prompt. An `Err` from `turn_face_up` cannot leak
    // the seed: every dispatch into this completion runs under the action
    // boundary, which restores the whole pre-action state on `Err`.
    // CR 702.37b: publish the payment fact for exactly this flip. The
    // keyword-synthesized "As this permanent is turned face up" replacement
    // reads it (`ReplacementCondition::TurnUpCostSourcePaid`) inside the
    // ordinary CR 616.1 pipeline `turn_face_up` runs — so the rider orders
    // with any other as-turned-face-up replacement and survives a paused
    // ordering prompt. The carrier is cleared at the next `resolve_top`, the
    // same lifecycle as `announced_source_x`; a following paid flip
    // overwrites it before ITS commit.
    state.turn_up_paid_cost_source = Some((source.object_id, cost_source));
    state.set_waiting_for(WaitingFor::Priority { player });
    turn_face_up(state, player, source.object_id, events)?;
    // CR 603.2 + CR 603.3b: when the pipeline paused, the reducer's settled
    // epilogue will not run for this action, so the `TurnedFaceUp` observer
    // triggers in `events` would be lost (measured: the "when turned face up"
    // draw never reached the stack). Park them into `deferred_triggers` — the
    // established authority for exactly this shape — for the drain once the
    // interposed choice settles. A no-op when the flip completed undisturbed.
    crate::game::triggers::park_observer_triggers_if_paused(state, events, 0);
    Ok(state.waiting_for.clone())
}

/// CR 702.37e: Turning a face-down permanent face up ends the morph effect and
/// the permanent "regains its normal characteristics". (CR 702.37c is the
/// CASTING half — it is what turns the card face down in the first place.)
///
/// Validates that the player controls the permanent and that it has morph/disguise
/// cost data stored. Sets `face_down = false`, restores characteristics from
/// stored `back_face`, and emits `GameEvent::TurnedFaceUp`.
pub fn turn_face_up(
    state: &mut GameState,
    player: PlayerId,
    object_id: ObjectId,
    events: &mut Vec<GameEvent>,
) -> Result<(), EngineError> {
    // All validation + cost derivation lives in `turn_face_up_prepare` so the
    // paid `GameAction::TurnFaceUp` special-action route and the free direct
    // callers agree on legality. The derived cost is charged by the special-action
    // handler before it calls this commit half; the free callers discard it.
    turn_face_up_prepare(state, object_id, player)?;

    // `turn_face_up_prepare` guaranteed the stored face is present; re-clone it
    // for the commit. The immutable borrow ends before `next_timestamp` below
    // (which takes `&mut self`).
    let back_face = state
        .objects
        .get(&object_id)
        .and_then(|obj| obj.back_face.clone())
        .ok_or_else(|| EngineError::InvalidAction("No stored face data".to_string()))?;

    // CR 613.7f: a permanent receives a new timestamp when it turns face up.
    // (Turning face DOWN in place is unreachable in the engine today — only
    // archenemy scheme `turn_face_down` exists, which is not a permanent event —
    // so stamping the turn-face-up path covers the reachable case.) All error
    // early-returns above precede this, so a blocked turn-up draws no timestamp.
    // Drawn before the `get_mut` borrow (`next_timestamp` takes `&mut self`).
    let ts = state.next_timestamp();

    // Restore original characteristics
    let obj = state.objects.get_mut(&object_id).unwrap();
    obj.clear_face_down_marks_record();
    obj.face_down = false;
    restore_face_down_stash(obj, back_face);
    obj.back_face = None;
    // Written after `restore_face_down_stash` so the back-face application
    // (which does not touch `timestamp`) cannot clobber the new stamp.
    obj.timestamp = ts;

    crate::game::layers::mark_layers_full(state);

    // CR 614.1e + CR 708.11: now that the permanent is face up
    // (carrying its real abilities), apply any "As ~ is turned face up, [effect]"
    // replacement effects as part of turning it up. The turn-up is not prevented
    // — the applier returns the event unchanged and performs its actions (e.g.
    // Hooded Hydra's +1/+1 counters) bound to this permanent.
    let proposed = crate::types::proposed_event::ProposedEvent::TurnFaceUp {
        object_id,
        applied: std::collections::HashSet::new(),
    };
    let _ = crate::game::replacement::replace_event(state, proposed, events);

    let incarnation = state.objects.get(&object_id).map(|obj| obj.incarnation);
    events.push(GameEvent::TurnedFaceUp {
        object_id,
        incarnation,
        zone: Some(Zone::Battlefield),
    });

    Ok(())
}

/// CR 701.40a: Shared helper that manifests a specific card face-down as a 2/2 creature.
/// Used by both `manifest()` (top of library) and Manifest Dread (player-selected card).
///
/// The card must already exist in `state.objects`. This function:
/// 1. Snapshots the card's original characteristics
/// 2. Moves it to the battlefield
/// 3. Applies face-down 2/2 creature overrides
/// 4. Stores originals in `back_face` for later turn-face-up
///
/// `source_id` is the spell or ability source responsible for the manifest entry.
pub fn manifest_card(
    state: &mut GameState,
    _player: PlayerId,
    object_id: ObjectId,
    source_id: ObjectId,
    profile: crate::types::ability::FaceDownProfile,
    controller: Option<PlayerId>,
    events: &mut Vec<GameEvent>,
) -> Result<(), EngineError> {
    if !state.objects.contains_key(&object_id) {
        return Err(EngineError::InvalidAction(
            "Object not found for manifest".to_string(),
        ));
    }

    // CR 701.40a + CR 708.3 + CR 614.1c: route the face-down manifest entry
    // through the zone-change pipeline. The delivery tail applies the vanilla
    // 2/2 face-down profile (snapshot real face into `back_face`, overwrite —
    // CR 708.2a) AND seeds enters-with-counters statics (Hardened Scales class),
    // which the raw `move_to_zone` + manual override skipped. The manual
    // post-move override is dropped (the tail is the single authority).
    //
    // CR 616.1: a battlefield-entry pause IS reachable — two co-played external
    // enter tap-state `Moved` effects writing in *opposite* directions (one
    // enters tapped, one enters untapped — the Frozen Aether + Spelunking class)
    // are last-applied-wins, a material CR 616.1e/f collision that surfaces an
    // ordering prompt (same-direction writes commute, no prompt — see
    // replacement.rs `CommuteClass::EnterTapped`/`EnterUntapped`). The bail is
    // correct and complete: the face-down profile rides the
    // parked event and the resume path applies it through the shared CR 708.3
    // helper (`zone_pipeline::apply_face_down_entry_profile`), so the manifest
    // resumes face down with nothing left for this helper to do.
    // CR 110.2a: An effect that puts an object onto the battlefield may specify
    // a controller other than the object's owner ("under your control"). When
    // `controller` is `Some`, the manifested card enters under that player's
    // control instead of the library owner's (Cybership routes the damaged
    // player's cards under the Cybership controller). The move is attributed to
    // `source_id` (the manifesting spell/ability), not the moved object.
    // CR 608.2c: manifest (CR 701.40a), manifest dread (CR 701.62a) and cloak
    // (CR 701.58a) all reach the battlefield through this one request, and they
    // are exactly the three effects the parser admits as chain-referent
    // producers (`oracle_effect::lower::publishes_chain_created_referent`). The
    // mark lives here, on the producer, rather than in a list of causes or call
    // sites that a fourth face-down delivery could silently join.
    let mut request =
        super::zone_pipeline::ZoneMoveRequest::effect(object_id, Zone::Battlefield, source_id)
            .face_down(profile)
            .publishing_chain_referent();
    if let Some(controller) = controller {
        request = request.under_control_of(controller);
    }
    match super::zone_pipeline::move_object(state, request, events) {
        // Both arms are silent about the chain referent: the publish lives in
        // `zone_pipeline::apply_face_down_entry_profile`, which the synchronous
        // delivery and the CR 616.1 resume both run.
        super::zone_pipeline::ZoneMoveResult::Done => Ok(()),
        super::zone_pipeline::ZoneMoveResult::NeedsChoice(_)
        | super::zone_pipeline::ZoneMoveResult::NeedsAuraAttachmentChoice => Ok(()),
    }
}

/// CR 608.2c: Record a face-down entrant as the chain's most-recent created
/// referent, so a following "it" / "that creature" anaphor
/// (`TargetFilter::LastCreated`) binds to it — "manifest dread, then attach
/// this Equipment to that creature" (Conductive Machete, #7531).
///
/// This writes the SAME slot the token producer writes
/// (`engine_replacement.rs`, `state.last_created_token_ids`). The slot's name
/// says "token", but its job is the anaphor's referent, not a claim about
/// token-ness: CR 608.2c binds a demonstrative to the thing the previous
/// instruction produced, and a manifested card and a created token are the same
/// thing to that binding. The parser side keys on the same equivalence
/// (`publishes_chain_created_referent`).
///
/// Assignment, not append — mirroring the token producer. The slot names the
/// MOST RECENT producer, so a chain that manifests twice leaves the second
/// entrant as the referent, which is what "that creature" means after it.
pub(crate) fn publish_face_down_entry_referent(state: &mut GameState, object_id: ObjectId) {
    state.last_created_token_ids = vec![object_id];
}

/// CR 608.2c: a chain-referent producer that is about to run clears the slot.
///
/// Without this, a producer that ends up producing NOTHING — manifest dread on
/// an empty library — would leave an EARLIER instruction's referent in place,
/// and the following demonstrative would bind to it. "Manifest dread, then
/// attach this Equipment to that creature" would equip a creature the sentence
/// never mentioned.
///
/// Mirrors the token producer, which assigns `last_created_token_ids =
/// created_ids` at its tail whether or not the count was zero. The manifest
/// family cannot assign at its tail — a CR 616.1 entry pause can park the
/// delivery past the end of the resolver — so the two halves are split: the
/// producer clears up front, the successful delivery publishes.
pub(crate) fn begin_face_down_referent_production(state: &mut GameState) {
    state.last_created_token_ids.clear();
}

/// Find the object id of the top card of `player`'s library, if any.
pub(crate) fn top_library_object(
    state: &GameState,
    player: PlayerId,
) -> Result<ObjectId, EngineError> {
    let player_state = state
        .players
        .iter()
        .find(|p| p.id == player)
        .ok_or_else(|| EngineError::InvalidAction("Player not found".to_string()))?;

    let top_card_id = state
        .library_of(player_state.id)
        .front()
        .copied()
        .ok_or_else(|| EngineError::InvalidAction("Library is empty".to_string()))?;

    // CR 400.3 + CR 701.40a + CR 701.58a: a shared-library top card is not
    // owned by the library's reading seat, so ownership is not a gate here.
    state
        .objects
        .get(&top_card_id)
        .filter(|obj| obj.zone == Zone::Library)
        .map(|obj| obj.id)
        .ok_or_else(|| EngineError::InvalidAction("Top card object not found".to_string()))
}

/// CR 701.40a: Manifest puts the top card of library onto battlefield face down as a 2/2 creature.
///
/// If the manifested card is a creature, it can later be turned face up by paying its mana cost.
pub fn manifest(
    state: &mut GameState,
    player: PlayerId,
    events: &mut Vec<GameEvent>,
) -> Result<(), EngineError> {
    let object_id = top_library_object(state, player)?;
    manifest_card(
        state,
        player,
        object_id,
        object_id,
        crate::types::ability::FaceDownProfile::vanilla_2_2(),
        None,
        events,
    )
}

#[cfg(test)]
mod tests {
    use super::super::printed_cards::snapshot_object_face;
    use super::*;
    use crate::game::object_reads::Reader;
    use crate::game::zones::create_object;
    use crate::types::ability::QuantityExpr;
    use crate::types::identifiers::CardId;
    use crate::types::mana::ManaColor;

    fn setup_morph_creature(state: &mut GameState, player: PlayerId) -> ObjectId {
        let id = create_object(
            state,
            CardId(1),
            player,
            "Secret Creature".to_string(),
            Zone::Hand,
        );
        let obj = state.objects.get_mut(&id).unwrap();
        obj.set_power(Some(4));
        obj.set_toughness(Some(5));
        obj.card_types = CardType {
            supertypes: vec![],
            core_types: vec![CoreType::Creature],
            subtypes: vec!["Beast".to_string()],
        };
        obj.keywords = vec![
            Keyword::morph(crate::types::mana::ManaCost::Cost {
                generic: 3,
                shards: vec![],
            }),
            Keyword::Trample,
        ];
        obj.abilities = Arc::new(vec![AbilityDefinition::new(
            crate::types::ability::AbilityKind::Activated,
            crate::types::ability::Effect::Draw {
                count: QuantityExpr::Fixed { value: 1 },
                target: crate::types::ability::TargetFilter::Controller,
            },
        )]);
        obj.color = vec![ManaColor::Green];
        id
    }

    #[test]
    fn play_face_down_creates_2_2_with_no_characteristics() {
        let mut state = GameState::new_two_player(42);
        let player = PlayerId(0);
        let id = setup_morph_creature(&mut state, player);
        let mut events = Vec::new();

        play_face_down(&mut state, player, id, &mut events).unwrap();

        let obj = &state.objects[&id];
        assert!(obj.face_down);
        assert_eq!(obj.zone, Zone::Battlefield);
        assert_eq!(obj.name, "");
        assert_eq!(obj.power(Reader::Outside), Some(2));
        assert_eq!(obj.toughness(Reader::Outside), Some(2));
        assert_eq!(obj.card_types.core_types, vec![CoreType::Creature]);
        assert!(obj.card_types.subtypes.is_empty());
        assert!(obj.keywords.is_empty());
        assert!(obj.abilities.is_empty());
        assert!(obj.color.is_empty());
    }

    /// CR 400.7 + CR 702.37e: a paused turn-face-up payment restored from a save that
    /// predates incarnation tracking must still flip the face-down permanent.
    #[test]
    fn legacy_source_incarnation_still_turns_face_up_after_payment() {
        let mut state = GameState::new_two_player(42);
        let player = PlayerId(0);
        let id = setup_morph_creature(&mut state, player);
        let mut events = Vec::new();
        play_face_down(&mut state, player, id, &mut events).unwrap();
        assert!(state.objects[&id].face_down);

        let legacy: ObjectIncarnationRef = serde_json::from_value(serde_json::json!(id.0)).unwrap();
        assert_eq!(legacy.incarnation, LEGACY_INCARNATION);

        finish_paid_turn_face_up(
            &mut state,
            player,
            legacy,
            TurnUpCostSource::Morph,
            None,
            &mut events,
        )
        .unwrap();

        assert!(!state.objects[&id].face_down);
        assert_eq!(state.objects[&id].name, "Secret Creature");
    }

    #[test]
    fn priority_omits_an_unpayable_turn_face_up_action() {
        use crate::types::game_state::WaitingFor;

        let mut state = GameState::new_two_player(42);
        let player = PlayerId(0);
        state.active_player = player;
        state.priority_player = player;
        state.waiting_for = WaitingFor::Priority { player };
        let id = setup_morph_creature(&mut state, player);
        play_face_down(&mut state, player, id, &mut Vec::new()).expect("play morph face down");
        let principal = crate::game::engine::priority_principal_for_preflight(&state)
            .expect("the synchronized priority window has a principal");

        assert!(
            priority_turn_face_up_candidates(&state, &principal).is_empty(),
            "Priority must not announce a turn-face-up action whose final cost cannot be paid"
        );
    }

    #[test]
    fn priority_applies_turn_face_up_cost_reductions_before_affordability() {
        use crate::types::ability::StaticDefinition;
        use crate::types::game_state::WaitingFor;
        use crate::types::mana::SpecialAction;
        use crate::types::statics::{CostModifyMode, StaticMode};

        let mut state = GameState::new_two_player(42);
        let player = PlayerId(0);
        state.active_player = player;
        state.priority_player = player;
        state.waiting_for = WaitingFor::Priority { player };
        let id = setup_morph_creature(&mut state, player);
        play_face_down(&mut state, player, id, &mut Vec::new()).expect("play morph face down");
        let reducer = create_object(
            &mut state,
            CardId(2),
            player,
            "Turn-up Reducer".to_string(),
            Zone::Battlefield,
        );
        state.objects.get_mut(&reducer).unwrap().static_definitions =
            vec![StaticDefinition::new(StaticMode::ReduceActionCost {
                action: SpecialAction::TurnFaceUp,
                mode: CostModifyMode::Reduce,
                amount: 3,
            })]
            .into();
        let principal = crate::game::engine::priority_principal_for_preflight(&state)
            .expect("the synchronized priority window has a principal");

        assert!(matches!(
            priority_turn_face_up_candidates(&state, &principal).as_slice(),
            [PriorityTurnFaceUpCandidate::Ready(_)]
        ));
    }

    #[test]
    fn priority_omits_hand_cards_without_a_face_down_keyword() {
        use crate::types::game_state::WaitingFor;

        let mut state = GameState::new_two_player(42);
        let player = PlayerId(0);
        state.active_player = player;
        state.priority_player = player;
        state.waiting_for = WaitingFor::Priority { player };
        create_object(
            &mut state,
            CardId(3),
            player,
            "Ordinary Creature".to_string(),
            Zone::Hand,
        );
        let principal = crate::game::engine::priority_principal_for_preflight(&state)
            .expect("the synchronized priority window has a principal");

        assert!(
            priority_play_face_down_announcements(&state, &principal).is_empty(),
            "Priority must not announce ordinary hand cards as face-down casts"
        );
    }

    /// CR 702.168d + CR 118.7a: Fugitive Codebreaker's disguise discount is
    /// evaluated when the special action is taken and cannot reduce the red pip.
    #[test]
    fn disguise_turn_face_up_cost_counts_instant_and_sorcery_cards() {
        use crate::types::ability::{CostReduction, CountScope, QuantityRef, TypeFilter, ZoneRef};
        use crate::types::keywords::DisguiseCost;
        use crate::types::mana::ManaCostShard;

        let mut state = GameState::new_two_player(42);
        let player = PlayerId(0);
        let id = setup_morph_creature(&mut state, player);
        state.objects.get_mut(&id).unwrap().keywords =
            vec![Keyword::Disguise(DisguiseCost::Reduced {
                cost: ManaCost::Cost {
                    generic: 5,
                    shards: vec![ManaCostShard::Red],
                },
                reduction: Box::new(CostReduction {
                    mode: crate::types::statics::CostModifyMode::Reduce,
                    amount_per: 1,
                    count: QuantityExpr::Ref {
                        qty: QuantityRef::ZoneCardCount {
                            zone: ZoneRef::Graveyard,
                            card_types: vec![TypeFilter::Instant, TypeFilter::Sorcery],
                            filter: None,
                            scope: CountScope::Controller,
                        },
                    },
                    condition: None,
                }),
            })];
        for (offset, card_type) in [CoreType::Instant, CoreType::Sorcery, CoreType::Creature]
            .into_iter()
            .enumerate()
        {
            let gy = create_object(
                &mut state,
                CardId(20 + offset as u64),
                player,
                format!("GY{offset}"),
                Zone::Graveyard,
            );
            state.objects.get_mut(&gy).unwrap().card_types.core_types = vec![card_type];
        }
        play_face_down(&mut state, player, id, &mut Vec::new()).unwrap();
        let (source, cost) =
            turn_face_up_prepare(&state, id, player).expect("disguise can turn face up");
        assert_eq!(source, TurnUpCostSource::Disguise);
        assert!(matches!(
            cost,
            TurnFaceUpCost::Mana(ManaCost::Cost { generic: 3, shards })
                if shards.as_slice() == [ManaCostShard::Red]
        ));
    }

    /// CR 616.1 + CR 708.3 discriminating test (fail-first): a face-down morph
    /// entry parked on a replacement-ordering prompt must resume FACE DOWN.
    ///
    /// Reachability: two co-played external enter tap-state `Moved` defs writing
    /// in *opposite* directions (one enters tapped, one enters untapped — the
    /// Frozen Aether + Spelunking class, both parse as ChangeZone Moved defs)
    /// are last-applied-wins, a material CR 616.1e/f collision that prompts —
    /// `move_object` parks the morph entry. (Same-direction writes are
    /// idempotent and commute without a prompt — see replacement.rs
    /// `CommuteClass::EnterTapped`/`EnterUntapped`.)
    ///
    /// The resume path (`handle_replacement_choice`'s ZoneChange arm) previously
    /// destructured the approved event with `..`, DISCARDING
    /// `face_down_profile`, and delivered via the raw mover — the morph resumed
    /// FACE UP, violating CR 708.3 and leaking the hidden card to the opponent.
    #[test]
    fn paused_face_down_morph_entry_resumes_face_down() {
        use crate::game::engine::apply_as_current;
        use crate::game::game_object::GameObject;
        use crate::types::ability::{ReplacementDefinition, TargetFilter};
        use crate::types::actions::GameAction;
        use crate::types::game_state::WaitingFor;
        use crate::types::replacements::ReplacementEvent;

        let mut state = GameState::new_two_player(42);
        let player = PlayerId(0);

        // A genuinely *material* enter tap-state collision: one replacement makes
        // the entrant enter tapped (Frozen Aether class), the other makes it
        // enter untapped (Spelunking / Archelos class). Opposite directions are
        // last-applied-wins, so CR 616.1e/f requires the controller to order them
        // and the entry parks on a ReplacementChoice. (Two same-direction writes
        // commute — see replacement.rs `CommuteClass::EnterTapped`/`EnterUntapped`.)
        for (offset, name, state_change) in [
            (
                0u64,
                "Frozen Aether",
                crate::types::ability::TapStateChange::Tap,
            ),
            (
                1,
                "Spelunking",
                crate::types::ability::TapStateChange::Untap,
            ),
        ] {
            let oid = ObjectId(9000 + offset);
            let mut src = GameObject::new(
                oid,
                CardId(900 + offset),
                PlayerId(1),
                name.to_string(),
                Zone::Battlefield,
            );
            src.replacement_definitions = vec![ReplacementDefinition::new(ReplacementEvent::Moved)
                .execute(AbilityDefinition::new(
                    crate::types::ability::AbilityKind::Spell,
                    crate::types::ability::Effect::SetTapState {
                        target: TargetFilter::SelfRef,
                        scope: crate::types::ability::EffectScope::Single,
                        state: state_change,
                    },
                ))
                .destination_zone(Zone::Battlefield)
                .description(name.to_string())]
            .into();
            state.objects.insert(oid, src);
            state.battlefield.push_back(oid);
        }

        let id = setup_morph_creature(&mut state, player);
        let mut events = Vec::new();
        play_face_down(&mut state, player, id, &mut events).unwrap();

        // CR 616.1: the colliding tap/untap (opposite-direction) writes parked
        // the entry — the card has NOT moved yet and the prompt is live.
        let WaitingFor::ReplacementChoice {
            player: chooser, ..
        } = state.waiting_for.clone()
        else {
            panic!(
                "expected parked ReplacementChoice for the tap/untap collision, got {:?}",
                state.waiting_for
            );
        };
        assert_eq!(
            state.objects[&id].zone,
            Zone::Hand,
            "entry must be parked, not delivered, while the prompt is live"
        );
        state.priority_player = chooser;

        apply_as_current(&mut state, GameAction::ChooseReplacement { index: 0 })
            .expect("resume replacement choice");

        let obj = &state.objects[&id];
        assert_eq!(obj.zone, Zone::Battlefield, "entry delivered after resume");
        // CR 616.1e/f: opposite-direction tap-state writes are last-applied-wins.
        // The chosen order (`index: 0`) lands the untapped write last, so the
        // resumed entry is untapped — confirming both colliding replacements ran
        // through the resume path and the chosen ordering was honored.
        assert!(
            !obj.tapped,
            "the chosen ordering's last-applied untap write must win on the resumed entry"
        );
        assert!(
            obj.face_down,
            "resumed morph entry must be FACE DOWN (CR 708.3) — face-up resume leaks the hidden card"
        );
        assert_eq!(
            obj.power(Reader::Outside),
            Some(2),
            "vanilla 2/2 face-down profile"
        );
        assert_eq!(
            obj.toughness(Reader::Outside),
            Some(2),
            "vanilla 2/2 face-down profile"
        );
        assert_eq!(obj.name, "", "face-down profile hides the printed name");
        assert!(obj.card_types.subtypes.is_empty());
        assert!(
            obj.back_face.is_some(),
            "real face snapshot stored so turn-face-up can restore it"
        );
    }

    /// §10.1 NO-OVER-SUPPRESSION guard (NOT a revert-tripwire): the CR 708.3/708.2a
    /// entry guard suppresses only the ENTERING object's OWN self-replacement
    /// (`is_entering`, i.e. `rid.source == entering object`). An EXTERNAL source's
    /// enters-tapped replacement has `is_entering == false` and must STILL apply to
    /// a face-down 2/2 (a face-down permanent is still a creature entering the
    /// battlefield). Install ONE type-agnostic external "enters tapped" `Moved`
    /// replacement (Frozen Aether class, `valid_card == None`) on a DIFFERENT
    /// permanent — single direction, so no CR 616.1 collision/prompt — then play a
    /// morph creature face down and assert it enters TAPPED.
    ///
    /// This passes WITH and WITHOUT the guard: it guards against a naive
    /// "skip all replacements on face-down entry" broadening, not against guard
    /// absence. The discriminator for the fix is
    /// `warden_played_face_down_gains_zero_counters` (0 → 2 on revert).
    #[test]
    fn external_enters_tapped_still_applies_to_face_down_entry() {
        use crate::game::game_object::GameObject;
        use crate::types::ability::{ReplacementDefinition, TargetFilter};
        use crate::types::replacements::ReplacementEvent;

        let mut state = GameState::new_two_player(42);
        let player = PlayerId(0);

        let oid = ObjectId(9000);
        let mut src = GameObject::new(
            oid,
            CardId(900),
            PlayerId(1),
            "Frozen Aether".to_string(),
            Zone::Battlefield,
        );
        src.replacement_definitions = vec![ReplacementDefinition::new(ReplacementEvent::Moved)
            .execute(AbilityDefinition::new(
                crate::types::ability::AbilityKind::Spell,
                crate::types::ability::Effect::SetTapState {
                    target: TargetFilter::SelfRef,
                    scope: crate::types::ability::EffectScope::Single,
                    state: crate::types::ability::TapStateChange::Tap,
                },
            ))
            .destination_zone(Zone::Battlefield)
            .description("Frozen Aether".to_string())]
        .into();
        state.objects.insert(oid, src);
        state.battlefield.push_back(oid);

        let id = setup_morph_creature(&mut state, player);
        let mut events = Vec::new();
        play_face_down(&mut state, player, id, &mut events).unwrap();

        let obj = &state.objects[&id];
        assert_eq!(
            obj.zone,
            Zone::Battlefield,
            "reach-guard: the face-down entry was delivered (single-direction write, no prompt)"
        );
        assert!(obj.face_down, "reach-guard: entered FACE DOWN (CR 708.3)");
        assert!(
            obj.tapped,
            "external (is_entering == false) enters-tapped replacement still applies to the \
             face-down 2/2 — the guard suppresses only the entrant's OWN self-replacement"
        );
    }

    #[test]
    fn turn_face_up_restores_original_characteristics() {
        let mut state = GameState::new_two_player(42);
        let player = PlayerId(0);
        let id = setup_morph_creature(&mut state, player);
        let mut events = Vec::new();

        play_face_down(&mut state, player, id, &mut events).unwrap();
        turn_face_up(&mut state, player, id, &mut events).unwrap();

        let obj = &state.objects[&id];
        assert!(!obj.face_down);
        assert_eq!(obj.name, "Secret Creature");
        assert_eq!(obj.power(Reader::Outside), Some(4));
        assert_eq!(obj.toughness(Reader::Outside), Some(5));
        assert!(obj.card_types.subtypes.iter().any(|i| i == "Beast"));
        assert!(obj.keywords.contains(&Keyword::Trample));
        assert!(obj
            .keywords
            .contains(&Keyword::morph(crate::types::mana::ManaCost::Cost {
                generic: 3,
                shards: vec![]
            })));
        assert_eq!(obj.abilities.len(), 1);
        assert_eq!(obj.color, vec![ManaColor::Green]);
    }

    /// CR 708.8 + CR 208.4b: a card edited in hand keeps its perpetual base and its
    /// perpetual bonus apart when it is played face down and turned face up.
    #[test]
    fn turn_face_up_restores_perpetual_base_and_bonus() {
        use crate::types::ability::{PerpetualModification, QuantityExpr};

        let mut state = GameState::new_two_player(42);
        let player = PlayerId(0);
        let id = setup_morph_creature(&mut state, player);
        for modification in [
            PerpetualModification::SetBasePowerToughness {
                power: 1,
                toughness: 1,
            },
            PerpetualModification::ModifyPowerToughness {
                power: QuantityExpr::Fixed { value: 1 },
                toughness: QuantityExpr::Fixed { value: 1 },
                keywords: vec![],
            },
        ] {
            let obj = state.objects.get_mut(&id).unwrap();
            obj.apply_perpetual_modification(&modification, &[]);
        }
        let mut events = Vec::new();

        play_face_down(&mut state, player, id, &mut events).unwrap();
        turn_face_up(&mut state, player, id, &mut events).unwrap();

        let obj = &state.objects[&id];
        assert_eq!(
            (
                obj.effective_base_power(Reader::Outside),
                obj.effective_base_toughness(Reader::Outside),
                obj.power(Reader::Outside),
                obj.toughness(Reader::Outside),
            ),
            (Some(1), Some(1), Some(2), Some(2)),
            "base, then live"
        );
    }

    /// F1: turning a permanent face up issues a new timestamp (CR 613.7f). The
    /// error early-returns (wrong controller / not face down / off battlefield)
    /// all precede the write, so a rejected turn-up draws no timestamp.
    /// Reverting Step 3 leaves the timestamp unchanged across the successful
    /// turn-up, so the strict-increase assert fails.
    #[test]
    fn turn_face_up_bumps_timestamp_only_on_success() {
        let mut state = GameState::new_two_player(42);
        let player = PlayerId(0);
        let id = setup_morph_creature(&mut state, player);
        let mut events = Vec::new();

        play_face_down(&mut state, player, id, &mut events).unwrap();
        let ts_before = state.objects[&id].timestamp;

        // Wrong controller: error before the write -> no timestamp drawn.
        assert!(turn_face_up(&mut state, PlayerId(1), id, &mut events).is_err());
        assert_eq!(
            state.objects[&id].timestamp, ts_before,
            "a rejected turn-up (wrong controller) must not draw a timestamp"
        );

        // Successful turn-up: new timestamp (CR 613.7f).
        turn_face_up(&mut state, player, id, &mut events).unwrap();
        assert!(
            state.objects[&id].timestamp > ts_before,
            "turning face up must issue a new timestamp (CR 613.7f)"
        );

        // Already face up: not-face-down error before the write -> no further bump.
        let ts_after = state.objects[&id].timestamp;
        assert!(turn_face_up(&mut state, player, id, &mut events).is_err());
        assert_eq!(state.objects[&id].timestamp, ts_after);
    }

    /// CR 116.2b + CR 708.7: Karlov Watchdog — "Permanents your opponents
    /// control can't be turned face up during your turn." A `CantBeTurnedFaceUp`
    /// static controlled by P0 blocks P1 from turning their own face-down
    /// creature up while it is P0's turn (the prohibition's `DuringYourTurn`
    /// condition), but permits it on P1's own turn. Discriminating: the assert
    /// `is_err()` on P0's turn flips to a successful turn-up if the prohibition
    /// check in `turn_face_up` is removed.
    #[test]
    fn karlov_watchdog_blocks_opponent_turn_face_up_during_your_turn() {
        use crate::types::ability::{
            ControllerRef, FilterProp, StaticDefinition, TargetFilter, TypedFilter,
        };
        use crate::types::statics::StaticMode;

        let mut state = GameState::new_two_player(42);
        let watchdog_controller = PlayerId(0);
        let opponent = PlayerId(1);

        // P1 controls a face-down morph creature.
        let face_down = setup_morph_creature(&mut state, opponent);
        let mut events = Vec::new();
        play_face_down(&mut state, opponent, face_down, &mut events).unwrap();
        assert!(state.objects[&face_down].face_down);

        // P0 controls a Karlov-Watchdog-class permanent: "Permanents your
        // opponents control can't be turned face up during your turn."
        let watchdog = create_object(
            &mut state,
            CardId(0x4A12),
            watchdog_controller,
            "Karlov Watchdog".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&watchdog).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.entered_battlefield_turn = Some(0);
            obj.static_definitions.push(
                StaticDefinition::new(StaticMode::CantBeTurnedFaceUp)
                    .affected(TargetFilter::Typed(
                        TypedFilter::permanent()
                            .controller(ControllerRef::Opponent)
                            .properties(vec![FilterProp::FaceDown]),
                    ))
                    .condition(crate::types::ability::StaticCondition::DuringYourTurn),
            );
        }

        // On P0's turn, the opponent's face-down permanent can't be turned up.
        state.active_player = watchdog_controller;
        let blocked = turn_face_up(&mut state, opponent, face_down, &mut events);
        assert!(
            blocked.is_err(),
            "during the watchdog controller's turn, the opponent must not be \
             able to turn their face-down creature up"
        );
        assert!(
            state.objects[&face_down].face_down,
            "the face-down creature must remain face down while prohibited"
        );

        // On the opponent's own turn, the prohibition's DuringYourTurn condition
        // (bound to the watchdog controller) no longer holds, so the turn-up is
        // permitted.
        state.active_player = opponent;
        turn_face_up(&mut state, opponent, face_down, &mut events)
            .expect("the opponent may turn their creature up on their own turn");
        assert!(!state.objects[&face_down].face_down);
    }

    #[test]
    fn turn_face_up_applies_as_turned_face_up_replacement() {
        use crate::types::counter::CounterType;

        let mut state = GameState::new_two_player(42);
        let player = PlayerId(0);
        let id = setup_morph_creature(&mut state, player);

        // CR 614.1e + CR 708.11: give the real face a Hooded-Hydra-style
        // "As ~ is turned face up, put five +1/+1 counters on it." replacement.
        {
            let def = crate::parser::oracle_replacement::parse_replacement_line(
                "As this creature is turned face up, put five +1/+1 counters on it.",
                "Secret Creature",
            )
            .expect("turn-face-up replacement should parse");
            assert_eq!(def.event, crate::types::ReplacementEvent::TurnFaceUp);
            let obj = state.objects.get_mut(&id).unwrap();
            obj.replacement_definitions.push(def.clone());
            Arc::make_mut(&mut obj.base_replacement_definitions).push(def);
        }

        let mut events = Vec::new();
        play_face_down(&mut state, player, id, &mut events).unwrap();
        turn_face_up(&mut state, player, id, &mut events).unwrap();

        // The replacement applied AS the permanent was turned face up — it gains
        // five +1/+1 counters (and there is no stack trigger / response window).
        assert_eq!(
            state.objects[&id]
                .counters(Reader::Outside)
                .get(&CounterType::Plus1Plus1)
                .copied()
                .unwrap_or(0),
            5,
            "the As-turned-face-up replacement must put five +1/+1 counters on it"
        );
    }

    #[test]
    fn turn_face_up_self_resolving_chain_applies_each_step_once() {
        use crate::types::ability::{AbilityDefinition, AbilityKind, Effect, TargetFilter};
        use crate::types::counter::CounterType;

        let mut state = GameState::new_two_player(42);
        let player = PlayerId(0);
        let id = setup_morph_creature(&mut state, player);

        // A two-step self-resolving "As ~ is turned face up" replacement: put two
        // +1/+1 counters on it, then put one more on it (both steps `SelfRef`).
        // `resolve_ability_chain` follows the typed `sub_ability` chain itself, so
        // each step must run EXACTLY once — total 3 counters, not 4 from a
        // double-resolved second step.
        {
            let inner = AbilityDefinition::new(
                AbilityKind::Spell,
                Effect::PutCounter {
                    counter_type: CounterType::Plus1Plus1,
                    count: QuantityExpr::Fixed { value: 1 },
                    target: TargetFilter::SelfRef,
                },
            );
            let mut outer = AbilityDefinition::new(
                AbilityKind::Spell,
                Effect::PutCounter {
                    counter_type: CounterType::Plus1Plus1,
                    count: QuantityExpr::Fixed { value: 2 },
                    target: TargetFilter::SelfRef,
                },
            );
            outer.sub_ability = Some(Box::new(inner));
            let def = crate::types::ability::ReplacementDefinition::new(
                crate::types::ReplacementEvent::TurnFaceUp,
            )
            .valid_card(TargetFilter::SelfRef)
            .execute(outer);
            let obj = state.objects.get_mut(&id).unwrap();
            obj.replacement_definitions.push(def.clone());
            Arc::make_mut(&mut obj.base_replacement_definitions).push(def);
        }

        let mut events = Vec::new();
        play_face_down(&mut state, player, id, &mut events).unwrap();
        turn_face_up(&mut state, player, id, &mut events).unwrap();

        assert_eq!(
            state.objects[&id]
                .counters(Reader::Outside)
                .get(&CounterType::Plus1Plus1)
                .copied()
                .unwrap_or(0),
            3,
            "each self-resolving step must apply exactly once (2 + 1), not double the sub-ability"
        );
    }

    #[test]
    fn turn_face_up_gaps_attach_to_external_target() {
        // CR 708.11: Gift of Doom's "As ~ is turned face up, you may attach it to
        // a creature" needs an external host *choice* made during the turn-up,
        // which the replacement-apply path does not model. It is gapped honestly
        // (no TurnFaceUp replacement is produced) rather than silently attaching
        // the Aura to the wrong object — only the self-resolving counter class is
        // modeled here.
        let attach = crate::parser::oracle_replacement::parse_replacement_line(
            "As this permanent is turned face up, you may attach it to a creature.",
            "Secret Creature",
        );
        assert!(
            !attach
                .as_ref()
                .is_some_and(|d| d.event == crate::types::ReplacementEvent::TurnFaceUp),
            "attach-to-an-external-creature turn-face-up must not be modeled as a \
             TurnFaceUp replacement (needs a turn-up-time choice)"
        );

        // The self-resolving counter class IS modeled.
        let counters = crate::parser::oracle_replacement::parse_replacement_line(
            "As this creature is turned face up, put five +1/+1 counters on it.",
            "Secret Creature",
        )
        .expect("self-counter turn-face-up replacement should parse");
        assert_eq!(counters.event, crate::types::ReplacementEvent::TurnFaceUp);
    }

    #[test]
    fn face_down_clears_printed_ref_and_turn_face_up_restores_it() {
        // CR 708.2a: a face-down 2/2 exposes no card identity, so its display
        // pointer (`printed_ref`) is cleared — including the baseline, so the
        // layer reset cannot resurrect the real card's art. Turning it face up
        // restores the original art from the snapshot in `back_face`.
        let mut state = GameState::new_two_player(42);
        let player = PlayerId(0);
        let id = setup_morph_creature(&mut state, player);
        let secret_ref = crate::types::card::PrintedCardRef {
            oracle_id: "secret-oracle-id".to_string(),
            face_name: "Secret Creature".to_string(),
        };
        {
            let obj = state.objects.get_mut(&id).unwrap();
            obj.printed_ref = Some(secret_ref.clone());
            obj.base_printed_ref = Some(secret_ref.clone());
        }

        let mut events = Vec::new();
        play_face_down(&mut state, player, id, &mut events).unwrap();
        assert_eq!(state.objects[&id].printed_ref, None);
        assert_eq!(state.objects[&id].base_printed_ref, None);
        // A layer pass must not restore the hidden card's art from a stale base.
        crate::game::layers::evaluate_layers(&mut state);
        assert_eq!(state.objects[&id].printed_ref, None);

        turn_face_up(&mut state, player, id, &mut events).unwrap();
        assert_eq!(state.objects[&id].printed_ref, Some(secret_ref.clone()));
        assert_eq!(state.objects[&id].base_printed_ref, Some(secret_ref));
    }

    #[test]
    fn turn_face_up_emits_event() {
        let mut state = GameState::new_two_player(42);
        let player = PlayerId(0);
        let id = setup_morph_creature(&mut state, player);
        let mut events = Vec::new();

        play_face_down(&mut state, player, id, &mut events).unwrap();
        events.clear();
        turn_face_up(&mut state, player, id, &mut events).unwrap();

        assert!(events
            .iter()
            .any(|e| matches!(e, GameEvent::TurnedFaceUp { object_id, .. } if *object_id == id)));
    }

    #[test]
    fn face_down_hides_identity_from_opponents() {
        let mut state = GameState::new_two_player(42);
        let player = PlayerId(0);
        let id = setup_morph_creature(&mut state, player);
        let mut events = Vec::new();

        play_face_down(&mut state, player, id, &mut events).unwrap();

        let obj = &state.objects[&id];
        // Server-side: face_down = true means opponents cannot see the identity
        assert!(obj.face_down);
        // The actual identity is stored in back_face (hidden from opponents in serialization)
        assert!(obj.back_face.is_some());
        let original = obj.back_face.as_ref().unwrap();
        assert_eq!(original.name, "Secret Creature");
        assert_eq!(original.power, Some(4));
    }

    #[test]
    fn manifest_puts_top_card_face_down_as_2_2() {
        let mut state = GameState::new_two_player(42);
        let player = PlayerId(0);

        // Add a card to the top of library
        let id = create_object(
            &mut state,
            CardId(10),
            player,
            "Library Creature".to_string(),
            Zone::Library,
        );
        let obj = state.objects.get_mut(&id).unwrap();
        obj.set_power(Some(3));
        obj.set_toughness(Some(3));
        obj.card_types = CardType {
            supertypes: vec![],
            core_types: vec![CoreType::Creature],
            subtypes: vec!["Elemental".to_string()],
        };
        obj.keywords = vec![Keyword::Flying];
        obj.color = vec![ManaColor::Blue];

        let mut events = Vec::new();
        manifest(&mut state, player, &mut events).unwrap();

        let obj = &state.objects[&id];
        assert!(obj.face_down);
        assert_eq!(obj.zone, Zone::Battlefield);
        assert_eq!(obj.name, "");
        assert_eq!(obj.power(Reader::Outside), Some(2));
        assert_eq!(obj.toughness(Reader::Outside), Some(2));
        assert!(obj.keywords.is_empty());

        // Original data preserved
        let original = obj.back_face.as_ref().unwrap();
        assert_eq!(original.name, "Library Creature");
        assert_eq!(original.power, Some(3));
    }

    #[test]
    fn manifested_creature_can_be_turned_face_up() {
        let mut state = GameState::new_two_player(42);
        let player = PlayerId(0);

        let id = create_object(
            &mut state,
            CardId(10),
            player,
            "Manifest Target".to_string(),
            Zone::Library,
        );
        let obj = state.objects.get_mut(&id).unwrap();
        obj.set_power(Some(5));
        obj.set_toughness(Some(5));
        obj.card_types = CardType {
            supertypes: vec![],
            core_types: vec![CoreType::Creature],
            subtypes: vec![],
        };

        let mut events = Vec::new();
        manifest(&mut state, player, &mut events).unwrap();

        // Turn face up (creature card can be turned up by paying mana cost)
        turn_face_up(&mut state, player, id, &mut events).unwrap();

        let obj = &state.objects[&id];
        assert!(!obj.face_down);
        assert_eq!(obj.name, "Manifest Target");
        assert_eq!(obj.power(Reader::Outside), Some(5));
    }

    #[test]
    fn manifested_creature_with_no_mana_cost_cannot_be_turned_face_up() {
        let mut state = GameState::new_two_player(42);
        let player = PlayerId(0);

        let id = create_object(
            &mut state,
            CardId(10),
            player,
            "No Cost Creature".to_string(),
            Zone::Library,
        );
        let obj = state.objects.get_mut(&id).unwrap();
        obj.set_power(Some(5));
        obj.set_toughness(Some(5));
        obj.card_types = CardType {
            supertypes: vec![],
            core_types: vec![CoreType::Creature],
            subtypes: vec![],
        };
        obj.mana_cost = ManaCost::NoCost;
        obj.base_mana_cost = ManaCost::NoCost;

        let mut events = Vec::new();
        manifest(&mut state, player, &mut events).unwrap();

        let result = turn_face_up(&mut state, player, id, &mut events);
        assert!(
            result.is_err(),
            "a manifested creature with no mana cost cannot be turned face up"
        );
    }

    /// Regression test for GitHub issue #2024: Controller can look at their
    /// own face-down manifested card on the battlefield. This test verifies
    /// the visibility system correctly exposes face-down cards to their controller.
    #[test]
    fn controller_can_see_own_face_down_manifested_card() {
        use crate::game::visibility::filter_state_for_viewer;

        let mut state = GameState::new_two_player(42);
        let controller = PlayerId(0);
        let opponent = PlayerId(1);

        let id = create_object(
            &mut state,
            CardId(10),
            controller,
            "Manifest Target".to_string(),
            Zone::Library,
        );
        let obj = state.objects.get_mut(&id).unwrap();
        obj.set_power(Some(5));
        obj.set_toughness(Some(5));
        obj.card_types = CardType {
            supertypes: vec![],
            core_types: vec![CoreType::Creature],
            subtypes: vec![],
        };

        let mut events = Vec::new();
        manifest(&mut state, controller, &mut events).unwrap();

        // Controller should see the full card
        let controller_view = filter_state_for_viewer(&state, controller);
        let controller_obj = controller_view.objects.get(&id).unwrap();
        assert_eq!(controller_obj.name, "Manifest Target");
        assert!(controller_obj.face_down);

        // Opponent should see it as hidden
        let opponent_view = filter_state_for_viewer(&state, opponent);
        let opponent_obj = opponent_view.objects.get(&id).unwrap();
        assert_eq!(opponent_obj.name, "Hidden Card");
        assert!(opponent_obj.face_down);
    }

    #[test]
    fn face_down_profile_applies_specified_characteristics() {
        // CR 708.2a + CR 205.1a: A Cyber-Controller-style profile overrides the
        // vanilla 2/2 default: 2/2, [Creature, Artifact], subtype "Cyberman".
        let mut state = GameState::new_two_player(42);
        let player = PlayerId(0);
        let id = setup_morph_creature(&mut state, player);
        let secret_ref = crate::types::card::PrintedCardRef {
            oracle_id: "secret-oracle-id".to_string(),
            face_name: "Secret Creature".to_string(),
        };
        {
            let obj = state.objects.get_mut(&id).unwrap();
            obj.printed_ref = Some(secret_ref.clone());
        }

        let original = snapshot_object_face(&state.objects[&id]);
        let profile = crate::types::ability::FaceDownProfile {
            power: Some(2),
            toughness: Some(2),
            body: crate::types::ability::FaceDownBody::Creature,
            extra_core_types: vec![CoreType::Artifact],
            subtypes: vec!["Cyberman".to_string()],
            ward: None,
            cause: crate::types::ability::FaceDownCause::Manifest,
        };
        {
            let obj = state.objects.get_mut(&id).unwrap();
            apply_face_down_creature_characteristics(obj, &profile);
            obj.back_face = Some(original);
        }

        let obj = &state.objects[&id];
        assert!(obj.face_down);
        assert_eq!(obj.name, "");
        assert_eq!(obj.power(Reader::Outside), Some(2));
        assert_eq!(obj.toughness(Reader::Outside), Some(2));
        // CR 708.2a: Creature always present; Artifact added (CR 205.1a).
        assert_eq!(
            obj.card_types.core_types,
            vec![CoreType::Creature, CoreType::Artifact]
        );
        assert_eq!(obj.card_types.subtypes, vec!["Cyberman".to_string()]);
        // printed_ref cleared (no exposed identity); the real face is in back_face.
        assert_eq!(obj.printed_ref, None);
        assert!(obj.back_face.is_some());
        assert_eq!(obj.back_face.as_ref().unwrap().name, "Secret Creature");
    }

    #[test]
    fn manifested_noncreature_cannot_be_turned_face_up() {
        let mut state = GameState::new_two_player(42);
        let player = PlayerId(0);

        let id = create_object(
            &mut state,
            CardId(10),
            player,
            "Lightning Bolt".to_string(),
            Zone::Library,
        );
        let obj = state.objects.get_mut(&id).unwrap();
        obj.card_types = CardType {
            supertypes: vec![],
            core_types: vec![CoreType::Instant],
            subtypes: vec![],
        };

        let mut events = Vec::new();
        manifest(&mut state, player, &mut events).unwrap();

        // Try to turn face up -- should fail (no morph cost, not a creature)
        let result = turn_face_up(&mut state, player, id, &mut events);
        assert!(result.is_err());
    }
}
