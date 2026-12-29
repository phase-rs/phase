//! Mulligan policies — sibling trait to `TacticalPolicy` for pre-game hand
//! evaluation.
//!
//! CR 103.5: the mulligan process — each player may take a mulligan;
//! mulliganed hands shuffle back and the player draws a new hand, putting
//! `mulligan_count` cards on the bottom. CR 103.6: opening-hand actions
//! after the mulligan process is complete (companion reveals, "begin the
//! game with ~" abilities) — not modeled here, but motivates why the
//! mulligan decision is a first-class AI concern.
//!
//! Each `MulliganPolicy` returns a `MulliganScore` — `ForceKeep`, `ForceMulligan`
//! (hard veto), or `Score { delta, reason }` (additive). The registry runs all
//! registered policies and aggregates with three-way precedence:
//!
//! - Any `ForceKeep` → keep (overrides every other verdict including `ForceMulligan`).
//! - Otherwise any `ForceMulligan` → the hand is mulliganed (reason kept in trace).
//! - Otherwise `sum(delta) > 0.0` means keep.
//!
//! Structured `PolicyReason` values give observability parity with
//! `TacticalPolicy` — `RUST_LOG=phase_ai::decision_trace=debug` emits the
//! per-policy trace.

use engine::game::filter::{matches_target_filter, FilterContext};
use engine::game::object_reads::Reader;
use engine::types::ability::{
    AbilityCost, AbilityDefinition, ContinuousModification, Effect, ReplacementMode, TargetFilter,
};
use engine::types::actions::GameAction;
use engine::types::game_state::{GameState, MulliganDecisionEntry, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::replacements::ReplacementEvent;
use engine::types::triggers::TriggerMode;
use engine::types::zones::Zone;
use engine::types::{card::LayoutKind, card_type::CoreType};

use crate::features::DeckFeatures;
use crate::plan::PlanSnapshot;
use crate::policies::registry::{PolicyId, PolicyReason};

pub mod aggro_keepables;
pub mod aristocrats_keepables;
pub mod bracket_keepables;
pub mod card_floor;
pub mod fixed_deck_keepables;
pub mod keepables_by_land_count;
pub mod landfall_keepables;
pub mod plus_one_counters_keepables;
pub mod ramp_keepables;
pub mod spellslinger_keepables;
pub mod tokens_wide_keepables;
pub mod tribal_density;

pub use aggro_keepables::AggroKeepablesMulligan;
pub use aristocrats_keepables::AristocratsKeepablesMulligan;
pub use bracket_keepables::BracketKeepablesMulligan;
pub use card_floor::MulliganCardFloor;
pub use fixed_deck_keepables::FixedDeckKeepMulligan;
pub use keepables_by_land_count::KeepablesByLandCount;

/// Extra cards beyond the normal kept hand size that `Keep` will put on the
/// bottom under a casual opening-deal rule (e.g. 3 for Texas Mulligan), read
/// directly from the engine's `viewer_mulligan_view`.
pub(super) fn keep_opening_excess(hand: &[ObjectId], state: &GameState) -> usize {
    let Some(player) = hand
        .iter()
        .find_map(|id| state.objects.get(id).map(|object| object.controller))
    else {
        return 0;
    };
    match engine::game::mulligan::viewer_mulligan_view(state, player) {
        Some(view)
            if view.kind == engine::game::mulligan::MulliganPresentationKind::TexasOpening =>
        {
            usize::from(view.bottom_on_keep)
        }
        _ => 0,
    }
}
pub use landfall_keepables::LandfallKeepablesMulligan;
pub use plus_one_counters_keepables::PlusOneCountersMulligan;
pub use ramp_keepables::RampKeepablesMulligan;
pub use spellslinger_keepables::SpellslingerKeepablesMulligan;
pub use tokens_wide_keepables::TokensWideKeepablesMulligan;
pub use tribal_density::TribalDensityMulligan;

/// Free reveals one seat takes before the AI declines further ones.
pub(crate) const FREE_REVEAL_BOUND: u8 = 5;

/// CR 103.5: whether the AI takes an engine-issued `FreeReveal`: only while the
/// registered pile can still clear the condition and the seat is under the bound.
pub(crate) fn takes_free_reveal(state: &GameState, entry: &MulliganDecisionEntry) -> bool {
    entry.free_reveals_taken < FREE_REVEAL_BOUND
        && !engine::game::mulligan::free_reveal_futile_for(state, entry.player)
}

/// Returns the alternative face only for modal double-faced cards. Other
/// double-faced layouts cannot be played as either face from a hand (CR 712.9).
pub(super) fn modal_back_face(
    object: &engine::game::game_object::GameObject,
) -> Option<&engine::game::game_object::BackFaceData> {
    object
        .back_face
        .as_ref()
        .filter(|face| face.layout_kind == Some(LayoutKind::Modal))
}

/// Whether this hand card can be played as a land. MDFCs are one card, so an
/// alternative land face contributes one land source even while its spell face
/// remains available to the rest of mulligan evaluation (CR 712.9).
pub(crate) fn is_land_source(object: &engine::game::game_object::GameObject) -> bool {
    object.card_types.core_types.contains(&CoreType::Land)
        || modal_back_face(object)
            .is_some_and(|face| face.card_types.core_types.contains(&CoreType::Land))
}

/// Whether this hand card has a nonland face that can be cast as a spell.
pub(super) fn has_spell_face(object: &engine::game::game_object::GameObject) -> bool {
    !object.card_types.core_types.contains(&CoreType::Land)
        || modal_back_face(object)
            .is_some_and(|face| !face.card_types.core_types.contains(&CoreType::Land))
}

/// Whether this hand card is a land without a spell face. Upper-bound land
/// heuristics use this rather than [`is_land_source`] so a flexible MDFC is not
/// treated as flood merely because it can also be played as a land.
pub(super) fn is_land_only_source(object: &engine::game::game_object::GameObject) -> bool {
    is_land_source(object) && !has_spell_face(object)
}

/// Conservative lower-bound forecast of actions available from an opening
/// hand through the player's first precombat main phase. It deliberately
/// excludes draws, opponent actions, and resources not already represented in
/// the hand: an inconclusive hand remains keepable rather than becoming a
/// false "dead hand" positive.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) struct OpeningHandActionForecast {
    probed: bool,
    has_legal_land_play: bool,
    usable_nonland_mana_source: bool,
    normal_action: bool,
}

impl OpeningHandActionForecast {
    pub(super) fn for_hand(hand: &[ObjectId], state: &GameState) -> Self {
        let Some(player) = hand
            .iter()
            .find_map(|object_id| state.objects.get(object_id).map(|object| object.controller))
        else {
            return Self::default();
        };

        let player_count = state.players.len() as u32;
        if player_count == 0 {
            return Self::default();
        }
        let mut forecast = Self::default();
        let first_turn = 1
            + (u32::from(player.0) + player_count - u32::from(state.current_starting_player.0))
                % player_count;
        for turn_number in [first_turn] {
            // The engine owns cast/activation legality, target availability, and
            // payment. The probe is the player's first precombat-main priority
            // window, with no draw, opponent action, or speculative
            // resource added to the clone. A positive result is therefore a
            // conservative lower-bound witness from this opening hand.
            let mut opening_main = state.clone();
            opening_main.turn_number = turn_number;
            opening_main.phase = Phase::PreCombatMain;
            opening_main.active_player = player;
            opening_main.priority_player = player;
            opening_main.waiting_for = WaitingFor::Priority { player };
            let (actions, _, actions_by_object) =
                engine::ai_support::legal_actions_full(&opening_main);

            for action in &actions {
                match action {
                    GameAction::PlayLand { object_id, .. } if hand.contains(object_id) => {
                        forecast.has_legal_land_play = true;
                    }
                    action if is_normal_opening_hand_action(action, hand) => {
                        forecast.normal_action = true;
                    }
                    _ => {}
                }
            }
            forecast.usable_nonland_mana_source |=
                actions_by_object.iter().any(|(object_id, actions)| {
                    hand.contains(object_id)
                        && opening_main.objects.get(object_id).is_some_and(|object| {
                            !is_land_source(object) && actions.iter().any(|action| {
                            matches!(
                                action,
                                GameAction::ActivateAbility { ability_index, .. }
                                    if object
                                        .abilities
                                        .get(*ability_index)
                                        .is_some_and(engine::game::mana_abilities::is_mana_ability)
                            )
                        })
                        })
                });
        }

        forecast.probed = true;
        forecast
    }

    /// A certified-dead hand has no legal land play (including an MDFC land),
    /// no immediately usable nonland mana source, and no normal cast or
    /// activation within this deliberately bounded model.
    pub(super) fn is_certified_dead_landless(self) -> bool {
        self.probed
            && !self.has_legal_land_play
            && !self.usable_nonland_mana_source
            && !self.normal_action
    }
}

/// The hand's mana development projected onto the battlefield, so the engine's
/// own payment and activation authority answers payability. Bounded: only the
/// ids the caller names are moved; the rest of the state is untouched.
#[derive(Clone)]
pub(super) struct HandProjection {
    state: GameState,
    player: PlayerId,
}

impl HandProjection {
    pub(super) fn from_state(state: &GameState, player: PlayerId) -> Self {
        Self {
            state: state.clone(),
            player,
        }
    }

    pub(super) fn for_cards(
        state: &GameState,
        player: PlayerId,
        cards: impl IntoIterator<Item = ObjectId>,
    ) -> Self {
        let faces = cards.into_iter().map(|id| {
            let use_back = state.objects.get(&id).is_some_and(|object| {
                !object.card_types.core_types.contains(&CoreType::Land)
                    && modal_back_face(object)
                        .is_some_and(|face| face.card_types.core_types.contains(&CoreType::Land))
            });
            (id, use_back)
        });
        Self::for_cards_with_faces(state, player, faces)
    }

    pub(super) fn for_cards_with_faces(
        state: &GameState,
        player: PlayerId,
        cards: impl IntoIterator<Item = (ObjectId, bool)>,
    ) -> Self {
        Self::for_cards_with_faces_inner(state, player, cards, false)
    }

    /// Ordered projection that resolves each card's entry-sacrifice
    /// replacement against the lands already projected, declining to the
    /// graveyard when the cost cannot be paid (CR 614.12a).
    pub(super) fn for_cards_with_faces_applying_entries(
        state: &GameState,
        player: PlayerId,
        cards: impl IntoIterator<Item = (ObjectId, bool)>,
    ) -> Self {
        Self::for_cards_with_faces_inner(state, player, cards, true)
    }

    fn for_cards_with_faces_inner(
        state: &GameState,
        player: PlayerId,
        cards: impl IntoIterator<Item = (ObjectId, bool)>,
        resolve_entry_replacements: bool,
    ) -> Self {
        let mut projected = state.clone();
        projected.pending_cast = None;
        projected.pending_cost_move_resume = None;
        projected.waiting_for = WaitingFor::Priority { player };
        projected.priority_player = player;
        for (id, use_back) in cards {
            if use_back {
                if let Some(object) = projected.objects.get_mut(&id) {
                    if object
                        .back_face
                        .as_ref()
                        .is_some_and(|face| face.layout_kind == Some(LayoutKind::Modal))
                    {
                        engine::game::printed_cards::swap_object_faces(object);
                    }
                }
            }
            project_hand_card(&mut projected, id, player, resolve_entry_replacements);
        }
        engine::game::layers::flush_layers(&mut projected);
        Self {
            state: projected,
            player,
        }
    }

    /// The same projection with card `id` showing its other modal face, so the
    /// engine's payer reads the face that will be on the stack (CR 712.8c).
    pub(super) fn with_face_swapped(&self, id: ObjectId, use_back: bool) -> Self {
        let mut fitted = self.state.clone();
        if use_back {
            if let Some(object) = fitted.objects.get_mut(&id) {
                if object
                    .back_face
                    .as_ref()
                    .is_some_and(|face| face.layout_kind == Some(LayoutKind::Modal))
                {
                    engine::game::printed_cards::swap_object_faces(object);
                }
            }
        }
        engine::game::layers::flush_layers(&mut fitted);
        Self {
            state: fitted,
            player: self.player,
        }
    }

    /// This projection plus `cards` moved from hand to battlefield untapped,
    /// used to probe a source's activation with the same land faces already
    /// selected for its payment forecast.
    pub(super) fn with_cards_on_battlefield(
        &self,
        cards: impl IntoIterator<Item = ObjectId>,
    ) -> Self {
        let mut projected = self.state.clone();
        for id in cards {
            project_hand_card(&mut projected, id, self.player, false);
        }
        engine::game::layers::flush_layers(&mut projected);
        Self {
            state: projected,
            player: self.player,
        }
    }

    pub(super) fn state(&self) -> &GameState {
        &self.state
    }

    pub(super) fn state_mut(&mut self) -> &mut GameState {
        &mut self.state
    }

    /// Model the next land drop as one colourless mana: the forecast assumes one
    /// more land by the third turn, but not a colour the hand does not hold.
    pub(super) fn with_progression_mana(mut self) -> Self {
        self.state.players[self.player.0 as usize].mana_pool.add(
            engine::types::mana::ManaUnit::new(
                engine::types::mana::ManaType::Colorless,
                ObjectId(0),
                false,
                Vec::new(),
            ),
        );
        self
    }

    /// CR 601.2h: the engine's Auto payer answers whether this projected board
    /// can pay `cost` for `source_id`.
    pub(super) fn can_pay_cost(
        &self,
        source_id: ObjectId,
        cost: &engine::types::mana::ManaCost,
    ) -> bool {
        engine::game::casting::can_pay_cost_after_auto_tap(
            &self.state,
            self.player,
            source_id,
            cost,
        )
    }
}

fn project_hand_card(
    state: &mut GameState,
    id: ObjectId,
    player: PlayerId,
    resolve_entry_replacements: bool,
) {
    let Some(zone) = state.objects.get(&id).map(|object| object.zone) else {
        return;
    };
    if !matches!(zone, Zone::Hand | Zone::Library) {
        return;
    }
    let entry_sacrifice = resolve_entry_replacements.then(|| {
        state
            .objects
            .get(&id)
            .and_then(entry_sacrifice_lands_replacement_for_object)
    });
    match zone {
        Zone::Hand => state.players[player.0 as usize]
            .hand
            .retain(|candidate| *candidate != id),
        Zone::Library => state.players[player.0 as usize]
            .library
            .retain(|candidate| *candidate != id),
        _ => {}
    }
    if let Some(Some((filter, count))) = entry_sacrifice {
        let ctx = FilterContext::from_source_with_controller(id, player);
        let candidates: Vec<ObjectId> = state
            .battlefield
            .iter()
            .copied()
            .filter(|candidate| {
                state.objects.get(candidate).is_some_and(|object| {
                    object.controller == player
                        && !object.tapped
                        && matches_target_filter(state, *candidate, &filter, &ctx)
                })
            })
            .collect();
        if candidates.len() < count as usize {
            // CR 614.12a: the entry cost must be paid before the permanent
            // enters; if the projected board cannot pay it, it goes to the
            // graveyard instead of the battlefield.
            if let Some(object) = state.objects.get_mut(&id) {
                object.controller = player;
                object.base_controller = Some(player);
                object.zone = Zone::Graveyard;
            }
            return;
        }
        for sacrificed in candidates.into_iter().take(count as usize) {
            if let Some(object) = state.objects.get_mut(&sacrificed) {
                object.zone = Zone::Graveyard;
                object.tapped = true;
            }
            state
                .battlefield
                .retain(|candidate| *candidate != sacrificed);
        }
    }
    state.battlefield.push_back(id);
    let turn = state.turn_number;
    if let Some(object) = state.objects.get_mut(&id) {
        object.zone = Zone::Battlefield;
        object.controller = player;
        object.base_controller = Some(player);
        object.tapped = false;
        // CR 302.6: the forecast assumes the permanent has been under this
        // controller's control since their last turn began.
        object.summoning_sick = false;
        object.entered_battlefield_turn = Some(turn.saturating_sub(1));
    }
    // CR 614.1c: model "enters with" self-counters before activation readiness
    // is queried (Gemstone Mine's mining counters and their kin).
    let entry_counters = state
        .objects
        .get(&id)
        .map(|object| {
            let mut counters = Vec::new();
            for replacement in object.replacement_definitions.iter_all() {
                if let Some(execute) = replacement.execute.as_deref() {
                    collect_self_entry_counters(execute, &mut counters);
                }
            }
            counters
        })
        .unwrap_or_default();
    let mut applied_entry_counters: Vec<(engine::types::counter::CounterType, u32)> = Vec::new();
    for (counter_type, count) in entry_counters {
        let amount =
            engine::game::quantity::resolve_quantity(state, &count, player, id).max(0) as u32;
        if amount > 0 {
            if let Some(object) = state.objects.get_mut(&id) {
                *object
                    .counters_mut(Reader::Outside)
                    .entry(counter_type.clone())
                    .or_insert(0) += amount;
            }
            applied_entry_counters.push((counter_type, amount));
        }
    }
    // CR 715.2b + CR 603.3: a Saga's chapter ability triggers when its entry
    // lore counter is added and resolves after it is put on the stack, which
    // can grant the land a mana ability (Urza's Saga's first chapter). The
    // forecast credits that mana ability after chapter I resolves, applying
    // self-granted mana abilities from entry triggers so source counting and
    // payment see the same board.
    let granted_abilities = state
        .objects
        .get(&id)
        .map(|object| {
            let mut granted = Vec::new();
            for entry in object.trigger_definitions.iter_all() {
                let trigger = &entry.definition;
                if !trigger_fires_on_entry(trigger, &applied_entry_counters) {
                    continue;
                }
                if let Some(execute) = trigger.execute.as_deref() {
                    collect_entry_granted_mana_abilities(execute, &mut granted);
                }
            }
            granted
        })
        .unwrap_or_default();
    if !granted_abilities.is_empty() {
        if let Some(object) = state.objects.get_mut(&id) {
            let mut changed = false;
            for ability in granted_abilities {
                if !object.base_abilities.contains(&ability) {
                    std::sync::Arc::make_mut(&mut object.base_abilities).push(ability);
                    changed = true;
                }
            }
            if changed {
                object.abilities = std::sync::Arc::clone(&object.base_abilities);
            }
        }
    }
}

pub(super) fn entry_sacrifice_lands_replacement_for_object(
    object: &engine::game::game_object::GameObject,
) -> Option<(TargetFilter, u32)> {
    object
        .replacement_definitions
        .iter_all()
        .find_map(entry_sacrifice_lands_replacement)
}

pub(super) fn entry_sacrifice_lands_replacement_for_face(
    object: &engine::game::game_object::GameObject,
    use_back: bool,
) -> Option<(TargetFilter, u32)> {
    if use_back {
        modal_back_face(object)?
            .replacement_definitions
            .iter_all()
            .find_map(entry_sacrifice_lands_replacement)
    } else {
        object
            .replacement_definitions
            .iter_all()
            .find_map(entry_sacrifice_lands_replacement)
    }
}

fn entry_sacrifice_lands_replacement(
    replacement: &engine::types::ability::ReplacementDefinition,
) -> Option<(TargetFilter, u32)> {
    if replacement.event != ReplacementEvent::Moved
        || replacement.destination_zone != Some(Zone::Battlefield)
    {
        return None;
    }
    let ReplacementMode::MayCost {
        cost,
        decline: Some(decline),
    } = &replacement.mode
    else {
        return None;
    };
    let AbilityCost::Sacrifice(sacrifice) = cost else {
        return None;
    };
    let count = sacrifice
        .requirement
        .fixed_count()
        .filter(|count| *count > 0)?;
    let declines_to_graveyard = matches!(
        &*decline.effect,
        Effect::ChangeZone {
            destination: Zone::Graveyard,
            target: TargetFilter::SelfRef,
            ..
        }
    );
    declines_to_graveyard.then(|| (sacrifice.target.clone(), count))
}

fn trigger_fires_on_entry(
    trigger: &engine::types::ability::TriggerDefinition,
    applied_entry_counters: &[(engine::types::counter::CounterType, u32)],
) -> bool {
    if trigger.condition.is_some() {
        return false;
    }
    match &trigger.mode {
        TriggerMode::CounterAdded => trigger.counter_filter.as_ref().is_some_and(|filter| {
            applied_entry_counters.iter().any(|(counter_type, count)| {
                *counter_type == filter.counter_type
                    && filter.threshold.is_none_or(|threshold| threshold <= *count)
            })
        }),
        TriggerMode::ChangesZone => trigger.destination == Some(Zone::Battlefield),
        _ => false,
    }
}

fn collect_entry_granted_mana_abilities(
    ability: &AbilityDefinition,
    out: &mut Vec<AbilityDefinition>,
) {
    if let Effect::GenericEffect {
        static_abilities, ..
    } = &*ability.effect
    {
        for definition in static_abilities {
            if definition.condition.is_some()
                || !definition
                    .affected
                    .as_ref()
                    .is_some_and(|filter| matches!(filter, TargetFilter::SelfRef))
            {
                continue;
            }
            for modification in &definition.modifications {
                if let ContinuousModification::GrantAbility { definition } = modification {
                    if engine::game::mana_abilities::is_mana_ability(definition)
                        && !out.contains(definition.as_ref())
                    {
                        out.push(definition.as_ref().clone());
                    }
                }
            }
        }
    }
    if let Some(sub) = ability.sub_ability.as_deref() {
        collect_entry_granted_mana_abilities(sub, out);
    }
    if let Some(else_ability) = ability.else_ability.as_deref() {
        collect_entry_granted_mana_abilities(else_ability, out);
    }
}

fn collect_self_entry_counters(
    ability: &engine::types::ability::AbilityDefinition,
    counters: &mut Vec<(
        engine::types::counter::CounterType,
        engine::types::ability::QuantityExpr,
    )>,
) {
    if let engine::types::ability::Effect::PutCounter {
        target: engine::types::ability::TargetFilter::SelfRef,
        counter_type,
        count,
    } = &*ability.effect
    {
        counters.push((counter_type.clone(), count.clone()));
    }
    if let Some(sub) = ability.sub_ability.as_deref() {
        collect_self_entry_counters(sub, counters);
    }
    if let Some(otherwise) = ability.else_ability.as_deref() {
        collect_self_entry_counters(otherwise, counters);
    }
}

fn is_normal_opening_hand_action(action: &GameAction, hand: &[ObjectId]) -> bool {
    match action {
        GameAction::CastSpell { object_id, .. }
        | GameAction::CastSpellForFree { object_id, .. }
        | GameAction::CastSpellAsMiracle { object_id, .. }
        | GameAction::CastSpellAsMadness { object_id, .. }
        | GameAction::Foretell { object_id, .. }
        | GameAction::PlayFaceDown { object_id, .. }
        | GameAction::ActivateAbility {
            source_id: object_id,
            ..
        } => hand.contains(object_id),
        GameAction::CastSpellAsSneak { hand_object, .. }
        | GameAction::CastSpellAsWebSlinging { hand_object, .. } => hand.contains(hand_object),
        _ => false,
    }
}

/// Whether the player under consideration is on the play or on the draw this
/// game. Derived by [`turn_order_for`]: `OnPlay` only for the starting side
/// where CR 103.8a/b skips its first draw; every seat in other multiplayer
/// games is `OnDraw` (CR 103.8c).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TurnOrder {
    OnPlay,
    OnDraw,
}

/// A single mulligan policy's verdict on an opening hand.
#[derive(Debug, Clone)]
pub enum MulliganScore {
    /// Hard veto toward keeping — outranks `ForceMulligan`. A policy emits this
    /// when the hand must not be mulliganed regardless of other verdicts
    /// (e.g. a card-count floor).
    ForceKeep { reason: PolicyReason },
    /// Hard veto — if any policy returns this (and none returns `ForceKeep`),
    /// the hand is mulliganed.
    ForceMulligan { reason: PolicyReason },
    /// Additive score contribution. Positive = prefer keeping; negative =
    /// prefer mulliganing.
    Score { delta: f64, reason: PolicyReason },
}

/// Aggregated decision produced by `MulliganRegistry::evaluate_hand`.
#[derive(Debug, Clone)]
pub struct MulliganDecision {
    pub keep: bool,
    pub trace: Vec<(PolicyId, MulliganScore)>,
}

/// Pre-game hand evaluation. Shares inputs with `TacticalPolicy` (features,
/// plan) but uses a different scoring interface — mulligan is a one-shot
/// choice, not a ranking over candidates.
pub trait MulliganPolicy: Send + Sync {
    fn id(&self) -> PolicyId;
    fn evaluate(
        &self,
        hand: &[ObjectId],
        state: &GameState,
        features: &DeckFeatures,
        plan: &PlanSnapshot,
        turn_order: TurnOrder,
        mulligans_taken: u8,
    ) -> MulliganScore;
}

/// Registry of mulligan policies. Aggregates per-policy verdicts into a
/// single `MulliganDecision` with three-way precedence:
/// any `ForceKeep` → keep (overrides everything); else any `ForceMulligan` →
/// mulligan; else `sum(delta) > 0.0` → keep.
pub struct MulliganRegistry {
    policies: Vec<Box<dyn MulliganPolicy>>,
}

impl Default for MulliganRegistry {
    fn default() -> Self {
        Self {
            policies: vec![
                // First so the decision trace reads floor-first; the position is
                // cosmetic — `evaluate_hand` consults every policy before deciding.
                Box::new(MulliganCardFloor),
                Box::new(KeepablesByLandCount),
                Box::new(LandfallKeepablesMulligan),
                Box::new(RampKeepablesMulligan),
                Box::new(TribalDensityMulligan),
                Box::new(AristocratsKeepablesMulligan),
                Box::new(AggroKeepablesMulligan),
                Box::new(TokensWideKeepablesMulligan),
                Box::new(PlusOneCountersMulligan),
                Box::new(SpellslingerKeepablesMulligan),
                Box::new(BracketKeepablesMulligan::new()),
                Box::new(FixedDeckKeepMulligan),
            ],
        }
    }
}

impl MulliganRegistry {
    pub fn evaluate_hand(
        &self,
        hand: &[ObjectId],
        state: &GameState,
        features: &DeckFeatures,
        plan: &PlanSnapshot,
        turn_order: TurnOrder,
        mulligans_taken: u8,
    ) -> MulliganDecision {
        let mut trace = Vec::with_capacity(self.policies.len());
        let mut forced_keep = false;
        let mut forced_mulligan = false;
        let mut total: f64 = 0.0;
        for policy in &self.policies {
            let score = policy.evaluate(hand, state, features, plan, turn_order, mulligans_taken);
            match &score {
                MulliganScore::ForceKeep { .. } => forced_keep = true,
                MulliganScore::ForceMulligan { .. } => forced_mulligan = true,
                MulliganScore::Score { delta, .. } => total += *delta,
            }
            trace.push((policy.id(), score));
        }

        let keep = if forced_keep {
            true
        } else if forced_mulligan {
            false
        } else {
            total > 0.0
        };

        if tracing::event_enabled!(target: "phase_ai::decision_trace", tracing::Level::DEBUG) {
            tracing::debug!(
                target: "phase_ai::decision_trace",
                ?trace,
                keep,
                mulligans_taken,
                "mulligan decision"
            );
        }

        MulliganDecision { keep, trace }
    }
}

/// Derive `TurnOrder` from the game state for a given player. For the purpose
/// of evaluating hand quality, what matters is whether this player will be on
/// the play (extra tempo, no first-turn draw) or on the draw (free card).
///
/// CR 103.8: only the starting side skips its first draw, and only where the
/// engine's [`first_player_skips_first_draw`] says so — the starting player in
/// a two-player game (CR 103.8a), the starting team in Two-Headed Giant
/// (CR 103.8b). In every other multiplayer game no one skips it (CR 103.8c), so
/// every seat is on the draw.
///
/// [`first_player_skips_first_draw`]: engine::game::turns::first_player_skips_first_draw
pub fn turn_order_for(state: &GameState, player: PlayerId) -> TurnOrder {
    let starting = state.current_starting_player;
    let on_starting_side =
        starting == player || engine::game::players::teammates(state, starting).contains(&player);
    if on_starting_side && engine::game::turns::first_player_skips_first_draw(state) {
        TurnOrder::OnPlay
    } else {
        TurnOrder::OnDraw
    }
}

/// Whether the registry keeps the player's current hand (the AI's own evaluation).
#[cfg(test)]
pub(crate) fn registry_keeps(state: &GameState, player: PlayerId) -> bool {
    let hand: Vec<ObjectId> = state.players[player.0 as usize]
        .hand
        .iter()
        .copied()
        .collect();
    let count = match &state.waiting_for {
        WaitingFor::MulliganDecision { pending, .. } => pending
            .iter()
            .find(|e| e.player == player)
            .map_or(0, |e| e.mulligan_count),
        _ => 0,
    };
    MulliganRegistry::default()
        .evaluate_hand(
            &hand,
            state,
            &DeckFeatures::default(),
            &PlanSnapshot::default(),
            turn_order_for(state, player),
            count,
        )
        .keep
}

// ─── Tests ────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod cedh_registration_tests {
    use engine::database::card_db::CardDatabase;
    use engine::game::deck_loading::{load_and_hydrate_decks, DeckPayload};
    use engine::types::format::FormatConfig;
    use std::sync::Arc;

    use engine::game::bracket_estimate::CommanderBracketTier;
    use engine::game::zones::create_object;
    use engine::types::ability::{
        AbilityCost, AbilityDefinition, AbilityKind, Effect, ManaProduction, QuantityExpr,
        TargetFilter, TypedFilter,
    };
    use engine::types::actions::MulliganChoice;
    use engine::types::card_type::CardType;
    use engine::types::game_state::{MulliganDecisionEntry, MulliganDecisionPhase, WaitingFor};
    use engine::types::identifiers::CardId;
    use engine::types::mana::ManaCost;
    use engine::types::zones::Zone;

    use super::*;
    use crate::features::DeckFeatures;
    use crate::plan::PlanSnapshot;
    use crate::policies::registry::PolicyId;

    #[test]
    fn default_registry_contains_bracket_keepables() {
        let reg = MulliganRegistry::default();
        let has = reg
            .policies
            .iter()
            .any(|p| p.id() == PolicyId::BracketKeepablesMulligan);
        assert!(
            has,
            "MulliganRegistry::default() must register BracketKeepablesMulligan"
        );
    }

    #[test]
    fn default_registry_contains_fixed_deck_keepables() {
        let reg = MulliganRegistry::default();
        let has = reg
            .policies
            .iter()
            .any(|p| p.id() == PolicyId::FixedDeckKeepMulligan);
        assert!(
            has,
            "MulliganRegistry::default() must register FixedDeckKeepMulligan \
             so Momir-family all-land hands are kept, not mulliganed to zero"
        );
    }

    #[test]
    fn default_registry_contains_card_floor() {
        let reg = MulliganRegistry::default();
        assert!(
            reg.policies
                .iter()
                .any(|p| p.id() == PolicyId::MulliganCardFloor),
            "MulliganRegistry::default() must register MulliganCardFloor so no deck \
             can chain-mulligan below the card floor"
        );
    }

    /// Minimal policy that always emits `ForceKeep`.
    struct AlwaysForceKeep;
    impl MulliganPolicy for AlwaysForceKeep {
        fn id(&self) -> PolicyId {
            PolicyId::BracketKeepablesMulligan
        }
        fn evaluate(
            &self,
            _hand: &[engine::types::identifiers::ObjectId],
            _state: &GameState,
            _features: &DeckFeatures,
            _plan: &PlanSnapshot,
            _turn_order: TurnOrder,
            _mulligans_taken: u8,
        ) -> MulliganScore {
            MulliganScore::ForceKeep {
                reason: PolicyReason::new("test_force_keep"),
            }
        }
    }

    /// Minimal policy that always emits `ForceMulligan`.
    struct AlwaysForceMulligan;
    impl MulliganPolicy for AlwaysForceMulligan {
        fn id(&self) -> PolicyId {
            PolicyId::KeepablesByLandCount
        }
        fn evaluate(
            &self,
            _hand: &[engine::types::identifiers::ObjectId],
            _state: &GameState,
            _features: &DeckFeatures,
            _plan: &PlanSnapshot,
            _turn_order: TurnOrder,
            _mulligans_taken: u8,
        ) -> MulliganScore {
            MulliganScore::ForceMulligan {
                reason: PolicyReason::new("test_force_mulligan"),
            }
        }
    }

    /// Minimal policy that always emits a strongly negative additive score —
    /// stands in for the archetype policies' depth-blind negatives, which sum to
    /// roughly −7.9 in the worst case and can outvote `KeepablesByLandCount`'s
    /// lone `Score { +2.0 }` at any mulligan depth.
    struct AlwaysNegativeScore;
    impl MulliganPolicy for AlwaysNegativeScore {
        fn id(&self) -> PolicyId {
            PolicyId::TribalDensityMulligan
        }
        fn evaluate(
            &self,
            _hand: &[engine::types::identifiers::ObjectId],
            _state: &GameState,
            _features: &DeckFeatures,
            _plan: &PlanSnapshot,
            _turn_order: TurnOrder,
            _mulligans_taken: u8,
        ) -> MulliganScore {
            MulliganScore::Score {
                delta: -9.0,
                reason: PolicyReason::new("test_always_negative"),
            }
        }
    }

    /// Add a card to `state` in `Zone::Hand` for player 0; returns its
    /// `ObjectId`. Mirrors `bracket_keepables.rs`'s private helper, with a distinct
    /// `CardId` base so the two test modules cannot be confused when read side
    /// by side.
    fn add_hand_card(
        state: &mut GameState,
        idx: u64,
        name: &str,
        core_types: Vec<CoreType>,
    ) -> ObjectId {
        let oid = create_object(
            state,
            CardId(4000 + idx),
            PlayerId(0),
            name.to_string(),
            Zone::Hand,
        );
        let obj = state.objects.get_mut(&oid).expect("just created");
        obj.card_types = CardType {
            supertypes: Vec::new(),
            core_types,
            subtypes: Vec::new(),
        };
        obj.mana_cost = ManaCost::generic(1);
        obj.base_card_types = obj.card_types.clone();
        obj.base_mana_cost = obj.mana_cost.clone();
        oid
    }

    fn add_zero_cost_action(state: &mut GameState, idx: u64) -> ObjectId {
        let object_id = add_hand_card(state, idx, "Zero-Cost Action", vec![CoreType::Artifact]);
        let object = state.objects.get_mut(&object_id).expect("just created");
        // `NoCost` is an absent, unpayable mana cost; this fixture models a
        // castable `{0}` spell for the opening-action witness.
        object.mana_cost = ManaCost::generic(0);
        Arc::make_mut(&mut object.abilities).push(AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::Draw {
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Controller,
            },
        ));
        object.base_mana_cost = object.mana_cost.clone();
        object.base_abilities = Arc::clone(&object.abilities);
        object_id
    }

    fn add_unaffordable_hand_activation(state: &mut GameState, idx: u64) -> ObjectId {
        let object_id = add_hand_card(
            state,
            idx,
            "Unaffordable Hand Activation",
            vec![CoreType::Artifact],
        );
        let mut ability = AbilityDefinition::new(
            AbilityKind::Activated,
            Effect::Draw {
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Controller,
            },
        );
        ability.activation_zone = Some(Zone::Hand);
        ability.cost = Some(AbilityCost::Mana {
            cost: ManaCost::generic(2),
        });
        Arc::make_mut(
            &mut state
                .objects
                .get_mut(&object_id)
                .expect("just created")
                .abilities,
        )
        .push(ability);
        let object = state.objects.get_mut(&object_id).expect("just created");
        object.base_abilities = Arc::clone(&object.abilities);
        object_id
    }

    fn add_targetless_zero_cost_spell(state: &mut GameState, idx: u64) -> ObjectId {
        let object_id = add_hand_card(
            state,
            idx,
            "Targetless Zero-Cost Spell",
            vec![CoreType::Instant],
        );
        let object = state.objects.get_mut(&object_id).expect("just created");
        object.mana_cost = ManaCost::generic(0);
        let abilities = Arc::make_mut(&mut object.abilities);
        abilities.clear();
        abilities.push(AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::DealDamage {
                amount: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Typed(TypedFilter::creature()),
                damage_source: None,
                excess: None,
            },
        ));
        object.base_mana_cost = object.mana_cost.clone();
        object.base_abilities = Arc::clone(&object.abilities);
        object_id
    }

    fn add_zero_cost_mana_source(state: &mut GameState, idx: u64) -> ObjectId {
        let object_id = add_hand_card(
            state,
            idx,
            "Zero-Cost Mana Source",
            vec![CoreType::Artifact],
        );
        let mut ability = AbilityDefinition::new(
            AbilityKind::Activated,
            engine::types::ability::Effect::Mana {
                produced: ManaProduction::Colorless {
                    count: QuantityExpr::Fixed { value: 1 },
                },
                restrictions: Vec::new(),
                grants: Vec::new(),
                expiry: None,
                target: None,
            },
        );
        ability.cost = Some(AbilityCost::Tap);
        ability.activation_zone = Some(Zone::Hand);
        Arc::make_mut(
            &mut state
                .objects
                .get_mut(&object_id)
                .expect("just created")
                .abilities,
        )
        .push(ability);
        let object = state.objects.get_mut(&object_id).expect("just created");
        object.base_abilities = Arc::clone(&object.abilities);
        object_id
    }

    /// A `GameState` sitting on the mulligan step, non-free-first, plus a real
    /// landless hand of `hand_size` nonland spells (naming the first card, for
    /// the Serum Powder pin).
    ///
    /// The hand must be real, not `&[]`: `KeepablesByLandCount` reads it, and
    /// an empty hand would take a different branch. And `waiting_for` must be
    /// set explicitly — the `GameState::new_two_player` default is not
    /// `MulliganDecision`, under which `MulliganCardFloor` abstains and every
    /// `keep == true` assertion below would fail for an unrelated reason.
    ///
    /// `hand_size` is a real axis, not a convenience: `7` is the only size
    /// production presents at a first `Declare` under the London mulligan, while
    /// `<= 4` covers the short-hand shapes that must not receive an automatic
    /// floor keep when they are certified dead.
    fn landless_hand_on_mulligan_step(
        first_card_name: &str,
        hand_size: u64,
    ) -> (GameState, Vec<ObjectId>) {
        let mut state = GameState::new_two_player(0);
        state.players[0].hand.clear();
        let mut hand = vec![add_hand_card(
            &mut state,
            0,
            first_card_name,
            vec![CoreType::Artifact],
        )];
        for i in 1..hand_size {
            hand.push(add_hand_card(
                &mut state,
                i,
                &format!("Filler {i}"),
                vec![CoreType::Creature],
            ));
        }
        state.waiting_for = WaitingFor::MulliganDecision {
            pending: vec![],
            free_first_mulligan: false,
            declared: Vec::new(),
        };
        (state, hand)
    }

    fn live_mulligan_declare_state(first_card_name: &str) -> (GameState, Vec<ObjectId>) {
        let (mut state, hand) = landless_hand_on_mulligan_step(first_card_name, 7);
        state.waiting_for = WaitingFor::MulliganDecision {
            pending: vec![MulliganDecisionEntry {
                free_reveals_taken: 0,
                player: PlayerId(0),
                mulligan_count: 4,
                phase: MulliganDecisionPhase::Declare,
            }],
            free_first_mulligan: false,
            declared: Vec::new(),
        };
        (state, hand)
    }

    /// `ForceKeep` must override a co-occurring `ForceMulligan` — the hand is kept.
    #[test]
    fn force_keep_overrides_force_mulligan() {
        let registry = MulliganRegistry {
            policies: vec![Box::new(AlwaysForceKeep), Box::new(AlwaysForceMulligan)],
        };
        let state = GameState::new_two_player(0);
        let decision = registry.evaluate_hand(
            &[],
            &state,
            &DeckFeatures::default(),
            &PlanSnapshot::default(),
            TurnOrder::OnPlay,
            0,
        );
        assert!(
            decision.keep,
            "ForceKeep must override ForceMulligan; expected keep=true, got keep=false"
        );
    }

    /// Without `ForceKeep`, a lone `ForceMulligan` produces `keep=false`.
    #[test]
    fn force_mulligan_alone_produces_mulligan() {
        let registry = MulliganRegistry {
            policies: vec![Box::new(AlwaysForceMulligan)],
        };
        let state = GameState::new_two_player(0);
        let decision = registry.evaluate_hand(
            &[],
            &state,
            &DeckFeatures::default(),
            &PlanSnapshot::default(),
            TurnOrder::OnPlay,
            0,
        );
        assert!(
            !decision.keep,
            "ForceMulligan without ForceKeep must produce keep=false"
        );
    }

    /// V7 — end-to-end: after the floor was lifted out of
    /// `BracketKeepablesMulligan` into `MulliganCardFloor`, a cEDH deck's `keep`
    /// is unchanged. The real floor policy's `ForceKeep` must still override the
    /// real cEDH policy's `ForceMulligan` through the registry's three-way
    /// aggregation — the whole point of the feature.
    #[test]
    fn cedh_floor_force_keep_overrides_force_mulligan_in_registry() {
        let cedh_features = DeckFeatures {
            effective_bracket_tier: engine::game::bracket_estimate::effective_tier(
                Some(CommanderBracketTier::Cedh),
                None,
            ),
            ..DeckFeatures::default()
        };
        // `MulliganCardFloor` abstains off-step, so `waiting_for` must be set
        // explicitly: with `free_first_mulligan: false` the floor engages at
        // mulligans_taken == 3 (`kept_hand_size_after(4, false) == 3 < 4`). An
        // A free normal action makes this hand non-dead, so this test still
        // isolates the registry's ForceKeep precedence.
        let mut state = GameState::new_two_player(0);
        state.waiting_for = WaitingFor::MulliganDecision {
            pending: vec![],
            free_first_mulligan: false,
            declared: Vec::new(),
        };
        let hand = vec![add_zero_cost_action(&mut state, 99)];

        let registry = MulliganRegistry {
            policies: vec![
                Box::new(MulliganCardFloor),
                Box::new(BracketKeepablesMulligan::new()),
                Box::new(AlwaysForceMulligan),
            ],
        };
        let decision = registry.evaluate_hand(
            &hand,
            &state,
            &cedh_features,
            &PlanSnapshot::default(),
            TurnOrder::OnPlay,
            3,
        );
        assert!(
            decision.keep,
            "the universal floor's ForceKeep must override a real ForceMulligan \
             for a cEDH deck; expected keep=true at mulligans_taken=3, got keep=false"
        );

        // Contrast: at mulligans_taken == 0 the floor is not engaged, so the
        // real cEDH policy force-mulligans the empty hand (< 2 lands) and the
        // registry mulligans.
        let decision_no_floor = registry.evaluate_hand(
            &hand,
            &state,
            &cedh_features,
            &PlanSnapshot::default(),
            TurnOrder::OnPlay,
            0,
        );
        assert!(
            !decision_no_floor.keep,
            "without the floor engaged, the real cEDH policy must mulligan; \
             expected keep=false at mulligans_taken=0, got keep=true"
        );
    }

    /// V5 — the floor wins the three-way aggregation for an ORDINARY
    /// (non-cEDH, non-fixed-deck) deck, through the REAL
    /// `MulliganRegistry::default()` rather than a hand-built vec, so
    /// de-registration is caught too.
    ///
    /// Before the floor existed this landless 7-card hand at `mulligans_taken = 4`
    /// hit `KeepablesByLandCount`'s `hand_lenient_reject` `ForceMulligan` and
    /// `keep` was false — this is the AI chain-mulliganing an ordinary deck
    /// toward a zero-card hand.
    #[test]
    fn default_registry_mulligans_certified_dead_hand_at_floor() {
        let (state, hand) = landless_hand_on_mulligan_step("Opening Spell", 7);
        let registry = MulliganRegistry::default();

        let decision = registry.evaluate_hand(
            &hand,
            &state,
            &DeckFeatures::default(),
            &PlanSnapshot::default(),
            TurnOrder::OnPlay,
            4,
        );
        assert!(
            !decision.keep,
            "a certified dead landless hand must remain mulliganable at the card floor; \
             expected keep=false at mulligans_taken=4"
        );

        // Contrast: outside the floor band the same hand is still mulliganed, so
        // the floor is depth-bounded rather than an unconditional keep. This
        // reuses the SAME `state` deliberately — a bare `GameState` would also
        // yield keep=false (the floor would abstain off-step), making the
        // contrast pass for the wrong reason.
        let decision_above_floor = registry.evaluate_hand(
            &hand,
            &state,
            &DeckFeatures::default(),
            &PlanSnapshot::default(),
            TurnOrder::OnPlay,
            2,
        );
        assert!(
            !decision_above_floor.keep,
            "above the floor band the landless hand must still be mulliganed; \
             expected keep=false at mulligans_taken=2 (kept_hand_size_after(3,false)==4)"
        );
    }

    #[test]
    fn actionable_mdfc_and_fast_mana_hands_stay_keepable_at_floor() {
        let registry = MulliganRegistry::default();

        let mut mdfc_state = GameState::new_two_player(0);
        let mdfc = add_hand_card(&mut mdfc_state, 10, "Modal Land", vec![CoreType::Instant]);
        let mut modal_back_face = engine::game::printed_cards::snapshot_object_face(
            mdfc_state.objects.get(&mdfc).expect("just created"),
        );
        modal_back_face.card_types = CardType {
            supertypes: Vec::new(),
            core_types: vec![CoreType::Land],
            subtypes: Vec::new(),
        };
        modal_back_face.layout_kind = Some(engine::types::card::LayoutKind::Modal);
        let mdfc_object = mdfc_state.objects.get_mut(&mdfc).expect("just created");
        mdfc_object.back_face = Some(modal_back_face);
        mdfc_state.waiting_for = WaitingFor::MulliganDecision {
            pending: vec![],
            free_first_mulligan: false,
            declared: Vec::new(),
        };

        let mdfc_forecast = OpeningHandActionForecast::for_hand(&[mdfc], &mdfc_state);
        assert!(
            !mdfc_forecast.is_certified_dead_landless(),
            "an MDFC with a legal land face must not be CertifiedDeadLandless"
        );
        assert!(
            matches!(
                MulliganCardFloor.evaluate(
                    &[mdfc],
                    &mdfc_state,
                    &DeckFeatures::default(),
                    &PlanSnapshot::default(),
                    TurnOrder::OnPlay,
                    3,
                ),
                MulliganScore::ForceKeep { ref reason } if reason.kind == "mulligan_card_floor"
            ),
            "the floor itself must ForceKeep the MDFC at depth three; the registry's land-count policy is not evidence for this classification"
        );

        let mdfc_decision = registry.evaluate_hand(
            &[mdfc],
            &mdfc_state,
            &DeckFeatures::default(),
            &PlanSnapshot::default(),
            TurnOrder::OnPlay,
            3,
        );
        assert!(
            mdfc_decision.keep,
            "an MDFC land play must not be certified dead"
        );

        let mut fast_mana_state = GameState::new_two_player(0);
        let fast_mana = add_zero_cost_mana_source(&mut fast_mana_state, 11);
        fast_mana_state.waiting_for = WaitingFor::MulliganDecision {
            pending: vec![],
            free_first_mulligan: false,
            declared: Vec::new(),
        };
        let fast_mana_forecast =
            OpeningHandActionForecast::for_hand(&[fast_mana], &fast_mana_state);
        assert!(
            fast_mana_forecast.usable_nonland_mana_source,
            "the fixture must witness a hand-activatable mana source, not a castable spell"
        );

        let fast_mana_decision = registry.evaluate_hand(
            &[fast_mana],
            &fast_mana_state,
            &DeckFeatures::default(),
            &PlanSnapshot::default(),
            TurnOrder::OnPlay,
            3,
        );
        assert!(
            fast_mana_decision.keep,
            "an immediate nonland action must not be certified dead"
        );
    }

    #[test]
    fn forecast_rejects_unaffordable_or_targetless_opening_actions() {
        let mut activation_state = GameState::new_two_player(0);
        let activation = add_unaffordable_hand_activation(&mut activation_state, 50);
        activation_state.waiting_for = WaitingFor::MulliganDecision {
            pending: vec![],
            free_first_mulligan: false,
            declared: Vec::new(),
        };
        assert!(
            OpeningHandActionForecast::for_hand(&[activation], &activation_state)
                .is_certified_dead_landless(),
            "a hand-zone activation with an unpaid {{2}} cost is not an opening action witness"
        );

        let mut targeted_spell_state = GameState::new_two_player(0);
        let targeted_spell = add_targetless_zero_cost_spell(&mut targeted_spell_state, 51);
        targeted_spell_state.waiting_for = WaitingFor::MulliganDecision {
            pending: vec![],
            free_first_mulligan: false,
            declared: Vec::new(),
        };
        assert!(
            OpeningHandActionForecast::for_hand(&[targeted_spell], &targeted_spell_state)
                .is_certified_dead_landless(),
            "a zero-cost spell with no legal creature target is not an opening action witness"
        );
    }

    #[test]
    fn momir_all_land_hand_force_keeps_without_dead_hand_override() {
        let mut state = GameState::new_two_player(0);
        state.format_config = engine::types::format::FormatConfig::momir();
        let hand: Vec<_> = (0..7)
            .map(|index| {
                add_hand_card(
                    &mut state,
                    index,
                    &format!("Momir Land {index}"),
                    vec![CoreType::Land],
                )
            })
            .collect();
        state.waiting_for = WaitingFor::MulliganDecision {
            pending: vec![],
            free_first_mulligan: false,
            declared: Vec::new(),
        };

        assert!(
            !OpeningHandActionForecast::for_hand(&hand, &state).is_certified_dead_landless(),
            "an all-land Momir hand has a legal opening land play"
        );

        let decision = MulliganRegistry::default().evaluate_hand(
            &hand,
            &state,
            &DeckFeatures::default(),
            &PlanSnapshot::default(),
            TurnOrder::OnPlay,
            4,
        );
        assert!(
            decision.keep,
            "the fixed-deck force keep must retain global precedence over ForceMulligan"
        );
    }

    /// V12 — a short, production-reachable hand is not granted a floor keep
    /// when its bounded opening forecast proves it cannot act.
    ///
    /// That branch was reachable in production, contrary to the
    /// "unreachable from production paths today" comment removed with it:
    /// `handle_serum_powder` redraws `exiled_count` cards and
    /// `handle_mulligan_bottom` credits `prepaid_mulligan_bottoms`, so a
    /// post-Powder re-entry reaches `Declare` holding
    /// `kept_hand_size_after(mulligans_taken, free_first)` cards — four or fewer
    /// once `mulligans_taken >= 3`. A 4-card landless hand at
    /// `mulligans_taken = 3` is the only fixture shape that distinguishes "the
    /// floor covers the deleted branch's domain" from "nobody covers it": every
    /// other `KeepablesByLandCount` fixture in the tree holds 5 cards or more and
    /// never entered that branch.
    ///
    #[test]
    fn certified_dead_short_hand_is_not_kept_by_floor() {
        let (state, hand) = landless_hand_on_mulligan_step("Post-Powder Spell", 4);
        assert_eq!(
            hand.len(),
            4,
            "fixture must sit inside the deleted hand_size<=4 branch's domain"
        );
        let registry = MulliganRegistry::default();

        let decision = registry.evaluate_hand(
            &hand,
            &state,
            &DeckFeatures::default(),
            &PlanSnapshot::default(),
            TurnOrder::OnPlay,
            3,
        );
        assert!(
            !decision.keep,
            "a 4-card landless hand at mulligans_taken=3 must remain mulliganable when \
             the opening forecast certifies no action; expected keep=false"
        );

        // Band-dependence instrument, on the SAME state: hold hand size at 4 and
        // move only the depth to 2 — outside the floor band — and the hand is
        // mulliganed. This isolates depth as the deciding variable, so the keep
        // above cannot be an unconditional one.
        //
        // NOTE this combination is NOT production-reachable: a non-free-first
        // `Declare` hand of 4 implies mulligans_taken == 3, because the hand is
        // `kept_hand_size_after(mulligans_taken, false) == 7 - mulligans_taken`.
        // It therefore carries evidence about the *predicate*, not about shipped
        // behaviour, and must not be counted as production-path coverage. The
        // production-reachable negative is the third assertion below.
        let decision_above_floor = registry.evaluate_hand(
            &hand,
            &state,
            &DeckFeatures::default(),
            &PlanSnapshot::default(),
            TurnOrder::OnPlay,
            2,
        );
        assert!(
            !decision_above_floor.keep,
            "outside the floor band a 4-card landless hand is mulliganed; the deleted \
             branch's unconditional short-hand keep is intentionally not restored"
        );

        // Production-reachable negative, and the real boundary. A post-Powder
        // re-entry at `mulligans_taken = 2` holds
        // `kept_hand_size_after(2, false) == 5` cards — one card above the deleted
        // branch's `<= 4` domain, and one depth above the floor's band — so it is
        // mulliganed by both the old code and the new. Paired with the keep at
        // (4 cards, depth 3) this pins that the floor takes over exactly where the
        // hand first drops into the deleted branch's domain, with no gap and no
        // overlap.
        let (state_five, hand_five) = landless_hand_on_mulligan_step("Post-Powder Spell", 5);
        let decision_five = registry.evaluate_hand(
            &hand_five,
            &state_five,
            &DeckFeatures::default(),
            &PlanSnapshot::default(),
            TurnOrder::OnPlay,
            2,
        );
        assert!(
            !decision_five.keep,
            "a 5-card landless hand at mulligans_taken=2 — the production post-Powder \
             shape one step above the floor band — must still be mulliganed; expected \
             keep=false (kept_hand_size_after(3,false)==4, so the floor abstains)"
        );
    }

    /// V6 — the floor also beats the ADDITIVE-NEGATIVE path, which no existing
    /// test covers. `KeepablesByLandCount`'s dominant deep-mulligan outcome is
    /// `Score { +2.0 }`, not `ForceMulligan`, and the eight archetype policies —
    /// every one of which binds `_mulligans_taken` as `input-unused` — can
    /// outvote it at any depth. `ForceKeep` is checked before the
    /// `else { total > 0.0 }` arm, so one floor closes both routes.
    #[test]
    fn floor_overrides_negative_total() {
        let mut state = GameState::new_two_player(0);
        state.waiting_for = WaitingFor::MulliganDecision {
            pending: vec![],
            free_first_mulligan: false,
            declared: Vec::new(),
        };
        let hand = vec![add_zero_cost_action(&mut state, 99)];

        let with_floor = MulliganRegistry {
            policies: vec![Box::new(MulliganCardFloor), Box::new(AlwaysNegativeScore)],
        };
        let decision = with_floor.evaluate_hand(
            &hand,
            &state,
            &DeckFeatures::default(),
            &PlanSnapshot::default(),
            TurnOrder::OnPlay,
            4,
        );
        assert!(
            decision.keep,
            "ForceKeep must outrank a strongly negative additive total; \
             expected keep=true at mulligans_taken=4, got keep=false"
        );

        // Non-vacuity: the same registry WITHOUT the floor mulligans on the
        // identical state, so the keep above is the floor's doing and not an
        // artifact of the aggregation.
        let without_floor = MulliganRegistry {
            policies: vec![Box::new(AlwaysNegativeScore)],
        };
        let decision_unfloored = without_floor.evaluate_hand(
            &hand,
            &state,
            &DeckFeatures::default(),
            &PlanSnapshot::default(),
            TurnOrder::OnPlay,
            4,
        );
        assert!(
            !decision_unfloored.keep,
            "without the floor a -9.0 total must mulligan; expected keep=false"
        );

        // Contrast: with the floor present but outside its band the negative
        // total still wins. Reuses the SAME `state` — a bare `GameState` would
        // also yield keep=false, which would make this pass for the wrong reason.
        let decision_above_floor = with_floor.evaluate_hand(
            &hand,
            &state,
            &DeckFeatures::default(),
            &PlanSnapshot::default(),
            TurnOrder::OnPlay,
            2,
        );
        assert!(
            !decision_above_floor.keep,
            "above the floor band the negative total must still mulligan; \
             expected keep=false at mulligans_taken=2"
        );
    }

    /// A dead Serum Powder-shaped hand is still eligible for the existing
    /// mulligan-time action path because the floor abstains rather than keeping
    /// it solely for card count.
    #[test]
    fn certified_dead_hand_keeps_serum_powder_path_reachable() {
        let (state, hand) = landless_hand_on_mulligan_step("Serum Powder", 7);
        let registry = MulliganRegistry::default();

        let decision = registry.evaluate_hand(
            &hand,
            &state,
            &DeckFeatures::default(),
            &PlanSnapshot::default(),
            TurnOrder::OnPlay,
            4,
        );
        assert!(
            !decision.keep,
            "a certified dead hand must stay mulliganable in the floor band so the \
             existing Serum Powder dispatch remains reachable"
        );

        let decision_above_floor = registry.evaluate_hand(
            &hand,
            &state,
            &DeckFeatures::default(),
            &PlanSnapshot::default(),
            TurnOrder::OnPlay,
            2,
        );
        assert!(
            !decision_above_floor.keep,
            "outside the floor band the Serum Powder path must remain reachable; \
             expected keep=false at mulligans_taken=2"
        );
    }

    /// Production-path pin for the actual chooser. The public search entry
    /// reads the real pending `Declare` entry, evaluates the default registry,
    /// and then maps a non-keep to Mulligan or Serum Powder. If card-floor
    /// abstention is removed, both rows regress to `Keep`.
    #[test]
    fn live_mulligan_chooser_mulligans_dead_hand_and_uses_serum_powder() {
        use rand::rngs::SmallRng;
        use rand::SeedableRng;

        let config = crate::config::create_config(
            crate::config::AiDifficulty::VeryHard,
            crate::config::Platform::Native,
        );

        let (dead_state, _) = live_mulligan_declare_state("Dead Opening Spell");
        let mut dead_rng = SmallRng::seed_from_u64(1);
        assert_eq!(
            crate::search::choose_action(&dead_state, PlayerId(0), &config, &mut dead_rng),
            Some(GameAction::MulliganDecision {
                choice: MulliganChoice::Mulligan,
            }),
            "the live chooser must carry the certified-dead floor abstention through to Mulligan"
        );

        let (powder_state, powder_hand) = live_mulligan_declare_state("Serum Powder");
        let powder_id = powder_hand[0];
        let mut powder_rng = SmallRng::seed_from_u64(2);
        assert_eq!(
            crate::search::choose_action(&powder_state, PlayerId(0), &config, &mut powder_rng),
            Some(GameAction::MulliganDecision {
                choice: MulliganChoice::UseSerumPowder {
                    object_id: powder_id,
                },
            }),
            "the live chooser must leave the existing Serum Powder dispatch reachable for a certified-dead hand"
        );
    }

    /// `p` is the chance a seven-card hand from the default list lacks two lands
    /// or two nonlands; a chain truncates only when its first `B + 1` hands are
    /// all offered, so `B` is the smallest bound with `p^(B+1) < 1e-5`.
    #[test]
    fn free_reveal_bound_is_the_smallest_with_a_negligible_truncation_chance() {
        fn choose(n: usize, k: usize) -> f64 {
            (0..k).fold(1.0, |acc, i| acc * (n - i) as f64 / (i + 1) as f64)
        }

        let db = CardDatabase::from_integration_fixture().expect("integration fixture loads");
        let mut state = GameState::new(FormatConfig::dandan(), 2, 0);
        load_and_hydrate_decks(&mut state, &DeckPayload::default(), Some(&db));
        let pool = state
            .deck_pool_of(PlayerId(0))
            .expect("the default list registers a pile");
        let (mut lands, mut total) = (0usize, 0usize);
        for entry in pool.current_main.iter() {
            total += entry.count as usize;
            if entry.card.card_type.core_types.contains(&CoreType::Land) {
                lands += entry.count as usize;
            }
        }
        assert!(lands > 0 && lands < total, "reach: a varied pile");

        let hand = 7_usize;
        let p: f64 = (0..=hand)
            .filter(|drawn_lands| *drawn_lands < 2 || hand - drawn_lands < 2)
            .map(|l| choose(lands, l) * choose(total - lands, hand - l) / choose(total, hand))
            .sum();
        let bound = i32::from(FREE_REVEAL_BOUND);
        assert!(p.powi(bound + 1) < 1e-5, "p = {p}");
        assert!(p.powi(bound) >= 1e-5, "p = {p}");
    }
}

#[cfg(test)]
mod turn_order_tests {
    use engine::types::format::FormatConfig;

    use super::*;

    /// CR 103.8a-c: on the play means skipping the first draw, which only the
    /// starting side of a two-player or Two-Headed Giant game does.
    #[test]
    fn turn_order_follows_the_first_draw_skip_rule() {
        let duel = GameState::new_two_player(42);
        let starter = duel.current_starting_player;
        let other = duel
            .players
            .iter()
            .map(|p| p.id)
            .find(|id| *id != starter)
            .expect("two seats");
        assert_eq!(turn_order_for(&duel, starter), TurnOrder::OnPlay);
        assert_eq!(turn_order_for(&duel, other), TurnOrder::OnDraw);

        // CR 103.8c: in a four-player Commander game no one skips the draw.
        let pod = GameState::new(FormatConfig::commander(), 4, 42);
        for player in pod.players.iter().map(|p| p.id) {
            assert_eq!(
                turn_order_for(&pod, player),
                TurnOrder::OnDraw,
                "{player:?}"
            );
        }

        // CR 103.8b: the starting team in Two-Headed Giant skips it together.
        let two_hg = GameState::new(FormatConfig::two_headed_giant(), 4, 42);
        let starter = two_hg.current_starting_player;
        let teammate = engine::game::players::teammates(&two_hg, starter)[0];
        assert_eq!(turn_order_for(&two_hg, starter), TurnOrder::OnPlay);
        assert_eq!(turn_order_for(&two_hg, teammate), TurnOrder::OnPlay);
        for opponent in two_hg
            .players
            .iter()
            .map(|p| p.id)
            .filter(|id| *id != starter && *id != teammate)
        {
            assert_eq!(turn_order_for(&two_hg, opponent), TurnOrder::OnDraw);
        }
    }
}
