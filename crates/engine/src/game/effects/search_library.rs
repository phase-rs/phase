use crate::game::filter::{
    matches_target_filter, matches_target_filter_in_owner_zone, objects_have_common_quality_value,
    FilterContext,
};
use crate::game::game_object::ObjectIncarnationRefExt;
use crate::game::object_reads::Reader;
use crate::game::quantity::resolve_quantity_with_targets;
use crate::game::static_abilities::prohibition_scope_matches_player;
use crate::types::ability::{
    AbilityDefinition, ControllerRef, Effect, EffectError, EffectKind, LibraryPosition,
    ParentTargetMissingReason, QuantityExpr, ResolvedAbility, SearchDestinationSplit,
    SearchOrderingHint, SearchSelectionConstraint, SearchZoneSelection, SharedQuality,
    SharedQualityRelation, SubAbilityLink, TargetFilter, TargetRef,
};
use crate::types::card_type::is_land_subtype;
use crate::types::events::{GameEvent, PlayerActionKind};
use crate::types::game_state::{
    ActiveLibrarySearch, ActiveSearchDecisionAuthority, ActiveSearchDecisionControl, GameState,
    ParentTargetOccurrences, ResolvedSearchSplit, ResolvingTriggerContext, WaitingFor,
};
use crate::types::identifiers::ObjectIncarnationRef;
use crate::types::player::PlayerId;
use crate::types::statics::{SearchProhibitionSubject, StaticMode};
use crate::types::zones::Zone;

/// CR 701.23a: Resolve `SearchLibrary.target_player` to the library owner's
/// `PlayerId`. Handles both the pre-resolved path (caster picked a Player at
/// cast time, e.g., "search target opponent's library" → `TargetRef::Player`
/// already in `ability.targets`) and the context-ref path (subject-inherited
/// filter like `ParentTargetController`, which resolves against the parent
/// target object's controller at resolution time).
///
/// Returns the caster as a safe fallback if neither resolves.
pub(super) fn resolve_library_owner(
    state: &GameState,
    ability: &ResolvedAbility,
    target_player: &TargetFilter,
) -> PlayerId {
    // CR 608.2c: "that player ... searches their library" under a player-scoped
    // trigger (Mornsong Aria, Maralen of the Mornsong: "each player's draw step")
    // names the scoped player's library, not the source controller's.
    // Resolved by the shared context resolver, the same authority the chained
    // `Shuffle { ScopedPlayer }` uses, so the search and the shuffle name the
    // same player.
    if matches!(target_player, TargetFilter::ScopedPlayer) {
        if let Some(player) = super::resolve_player_for_context_ref(state, ability, target_player) {
            return player;
        }
    }
    // Pre-resolved: a TargetRef::Player was picked at cast time.
    if let Some(pid) = ability.targets.iter().find_map(|t| match t {
        TargetRef::Player(pid) => Some(*pid),
        _ => None,
    }) {
        return pid;
    }
    // CR 608.2c: Context-ref — "its controller" resolves against the first
    // object in the parent ability chain's targets (the Destroyed permanent
    // for Assassin's Trophy, the exiled spell for Praetor's Grasp variants, …).
    if matches!(target_player, TargetFilter::ParentTargetController) {
        if let Some(player) = crate::game::ability_utils::parent_target_controller(ability, state) {
            return player;
        }
    }
    // CR 701.23a + CR 108.3 / CR 109.4: An object-relative name-hate search
    // (The End, Deadly Cover-Up, Crumble to Dust, Surgical Extraction, Test of
    // Talents, Deicide) carries its searched player as a `Typed` controller-ref
    // (`ParentTargetOwner` / `ParentTargetController`) on `target_player`. Only
    // the *searched zones' owner* is derived here; the caster remains the
    // searcher (`searcher_is_library_owner(Typed{..}) == false`, CR 701.23a
    // asymmetric). The bare `ParentTargetController` branch above is untouched so
    // Assassin's Trophy's self-search is preserved.
    if let TargetFilter::Typed(tf) = target_player {
        if let Some(ctrl) = &tf.controller {
            if let Some(pid) = crate::game::filter::controller_ref_player(
                state,
                ability.source_id,
                Some(ability.controller),
                Some(ability),
                ctrl,
            ) {
                return pid;
            }
        }
    }
    ability.controller
}

/// CR 701.23a + CR 117.3a: The "searcher" is the player following the "search"
/// instruction. For subject-anchored targets (e.g., "its controller may search
/// their library"), the subject is both the library owner and the searcher —
/// they pick the card from their own library. For target-selected libraries
/// ("search target opponent's library"), the caster searches through the
/// chosen opponent's library.
fn searcher_is_library_owner(target_player: &TargetFilter) -> bool {
    matches!(
        target_player,
        // CR 702.124j: "Partner with" — target player searches their own library,
        // so when the target is selected via TargetFilter::Player (any player),
        // the targeted player is both the library owner and the searcher.
        // Asymmetric searches (Bribery, Praetor's Grasp) use Opponent/specific
        // player targets where the controller is the searcher — those use
        // target_player: Some(Opponent) which falls through to the else branch.
        TargetFilter::Player
            | TargetFilter::ParentTargetController
            // "That player searches their library", not "search that player's library".
            | TargetFilter::DeclaredPlayer { .. }
            | TargetFilter::TriggeringPlayer
            | TargetFilter::TriggeringSpellController
            | TargetFilter::TriggeringSpellOwner
            // "At the beginning of each player's draw step, that player ...
            // searches their library" (Mornsong Aria, Maralen of the
            // Mornsong): the scoped player searches, not the source's controller.
            | TargetFilter::ScopedPlayer
    )
}

/// CR 701.23 + CR 101.2 + CR 609.3: A prohibited library search is
/// impossible. The cause-controller form binds both pronouns in
/// "their controller to search their library" to the cause's controller.
fn is_library_search_prohibited(
    state: &GameState,
    searcher: PlayerId,
    library_owner: PlayerId,
    cause_controller: PlayerId,
) -> bool {
    // CR 702.26b + CR 604.1: Functioning gate owned by `battlefield_active_statics`.
    for (bf_obj, def) in crate::game::functioning_abilities::battlefield_active_statics(state) {
        let StaticMode::CantSearchLibrary { ref cause, subject } = def.mode else {
            continue;
        };
        let scoped_player = match subject {
            SearchProhibitionSubject::Searcher => searcher,
            SearchProhibitionSubject::CauseController
                if searcher == cause_controller && library_owner == cause_controller =>
            {
                cause_controller
            }
            SearchProhibitionSubject::CauseController => continue,
        };
        if prohibition_scope_matches_player(cause, scoped_player, bf_obj.id, state) {
            return true;
        }
    }
    false
}

/// CR 701.23f + CR 614.1a: smallest active top-N library-search restriction
/// applying to `searcher_id` (a searcher restricted by a
/// `RestrictLibrarySearchToTop` source under its controller-relative `who`).
/// None = unrestricted. Multiple sources stack as the minimum (Aven Mindcensor
/// pairs all converge on the tightest cap).
#[expect(clippy::disallowed_methods, reason = "printed search cap")]
fn library_search_top_limit(state: &GameState, searcher_id: PlayerId) -> Option<u32> {
    crate::game::functioning_abilities::battlefield_active_statics(state)
        .filter_map(|(bf_obj, def)| match def.mode {
            StaticMode::RestrictLibrarySearchToTop { ref who, count }
                if prohibition_scope_matches_player(who, searcher_id, bf_obj.id, state) =>
            {
                Some(count)
            }
            _ => None,
        })
        .min()
}

/// CR 701.23a + CR 608.2d: Each found card must be a distinct object from
/// the offered search pool. Empty selections are structurally valid; callers
/// separately enforce count policy, printed constraints, and scoped liveness.
/// Borrows the selections without allocating or changing their delivery order.
pub(crate) fn selection_is_distinct_subset(
    chosen: &[crate::types::identifiers::ObjectId],
    offered: &[crate::types::identifiers::ObjectId],
) -> bool {
    chosen
        .iter()
        .enumerate()
        .all(|(index, id)| offered.contains(id) && !chosen[..index].contains(id))
}

/// CR 608.2c: Validate a chosen card-id set against the search-selection
/// constraint propagated from `Effect::SearchLibrary.selection_constraint`.
/// Centralized here so the resolver, the engine submission guard, and the AI
/// candidate filter share one authority — adding a new constraint variant
/// requires changes only at this single site (and the parser / enum).
pub fn selection_satisfies_constraint(
    state: &GameState,
    chosen: &[crate::types::identifiers::ObjectId],
    constraint: &SearchSelectionConstraint,
) -> bool {
    match constraint {
        SearchSelectionConstraint::None => true,
        SearchSelectionConstraint::SharesQualities {
            qualities,
            relation,
        } => qualities.iter().all(|quality| match relation {
            SharedQualityRelation::DoesNotShare => {
                selection_has_distinct_quality(state, chosen, quality)
            }
            // CR 608.2d + CR 701.23a: "cards that share a <quality>" — the chosen
            // set must have a value in common (CR 205.3i land types for Myriad
            // Landscape); one or zero cards is a legal partial find (CR 701.23b).
            SharedQualityRelation::Shares => {
                objects_have_common_quality_value(state, chosen, quality)
            }
        }),
        SearchSelectionConstraint::TotalManaValue { comparator, value } => {
            let mut total = 0;
            for id in chosen {
                let Some(obj) = state.objects.get(id) else {
                    return false;
                };
                // CR 202.3d + CR 709.4b: searched cards are in a library (off the
                // stack), so a split card contributes its combined mana value.
                total += obj.effective_mana_value() as i32;
            }
            comparator.evaluate(total, *value)
        }
        SearchSelectionConstraint::MatchEachFilter { filters } => {
            selection_matches_each_filter(state, chosen, filters)
        }
    }
}

pub(crate) fn selection_matches_each_filter(
    state: &GameState,
    chosen: &[crate::types::identifiers::ObjectId],
    filters: &[TargetFilter],
) -> bool {
    // CR 701.23b: stated-quality search may fail to find some or all cards.
    // A short (or empty) selection is legal as long as every chosen card can
    // claim a distinct, matching, unused filter slot — leftover slots stay
    // unfilled. Over-selection (more cards than slots) is still illegal.
    // CR 701.23b does not cover a public zone. There an "and/or" choice may
    // still name fewer descriptions (CR 608.2d), and a search for several
    // described cards may find any, all or none of them (ruling on Nissa's
    // Encouragement, 2017-07-14).
    if chosen.len() > filters.len() {
        return false;
    }
    let mut used = vec![false; filters.len()];
    assign_each_chosen_to_distinct_slot(state, chosen, filters, &mut used, 0)
}

/// Card-anchored backtracking matcher: each chosen card must claim a distinct,
/// matching, still-unused filter slot. Leftover slots may go unfilled — the
/// fail-to-find case (CR 701.23b). Backtracking (not greedy) is
/// required: for filters `[basic-or-Shrine, Shrine]` and chosen `[shrine, basic]`,
/// a greedy first-match would bind shrine→slot0 then fail basic→slot1, falsely
/// rejecting the legal assignment shrine→slot1, basic→slot0.
fn assign_each_chosen_to_distinct_slot(
    state: &GameState,
    chosen: &[crate::types::identifiers::ObjectId],
    filters: &[TargetFilter],
    used: &mut [bool],
    card_idx: usize,
) -> bool {
    if card_idx == chosen.len() {
        return true;
    }

    let filter_ctx = FilterContext::neutral();
    let card_id = chosen[card_idx];
    (0..filters.len()).any(|slot_idx| {
        if used[slot_idx] || !matches_target_filter(state, card_id, &filters[slot_idx], &filter_ctx)
        {
            return false;
        }
        used[slot_idx] = true;
        let matched =
            assign_each_chosen_to_distinct_slot(state, chosen, filters, used, card_idx + 1);
        used[slot_idx] = false;
        matched
    })
}

fn selection_has_distinct_quality(
    state: &GameState,
    chosen: &[crate::types::identifiers::ObjectId],
    quality: &SharedQuality,
) -> bool {
    match quality {
        SharedQuality::Name => {
            let mut seen = std::collections::HashSet::new();
            chosen.iter().all(|id| match state.objects.get(id) {
                // CR 201.2b: searched cards have different names only if each
                // has a name and no two objects in the group have a name in common.
                Some(obj) if !obj.name.is_empty() => seen.insert(obj.name.as_str()),
                _ => false,
            })
        }
        SharedQuality::ManaValue => {
            let mut seen = std::collections::HashSet::new();
            chosen.iter().all(|id| match state.objects.get(id) {
                // CR 202.3d + CR 709.4b: distinct combined mana values off the
                // stack (a split card's MV is both halves combined).
                Some(obj) => seen.insert(obj.effective_mana_value()),
                None => false,
            })
        }
        SharedQuality::Power => {
            let mut seen = std::collections::HashSet::new();
            chosen.iter().all(|id| match state.objects.get(id) {
                Some(obj) => obj
                    .power(Reader::Ability)
                    .is_none_or(|power| seen.insert(power)),
                None => false,
            })
        }
        SharedQuality::Toughness => {
            let mut seen = std::collections::HashSet::new();
            chosen.iter().all(|id| match state.objects.get(id) {
                Some(obj) => obj
                    .toughness(Reader::Ability)
                    .is_none_or(|toughness| seen.insert(toughness)),
                None => false,
            })
        }
        SharedQuality::TotalPowerToughness => {
            let mut seen = std::collections::HashSet::new();
            chosen.iter().all(|id| match state.objects.get(id) {
                Some(obj) => obj
                    .power(Reader::Ability)
                    .zip(obj.toughness(Reader::Ability))
                    // CR 107.1: the exact total; see `shared_quality_values`.
                    .is_none_or(|(power, toughness)| {
                        seen.insert(i64::from(power) + i64::from(toughness))
                    }),
                None => false,
            })
        }
        SharedQuality::CardType => {
            let mut seen = std::collections::HashSet::new();
            chosen.iter().all(|id| match state.objects.get(id) {
                Some(obj) => obj
                    .card_types
                    .core_types
                    .iter()
                    .all(|card_type| seen.insert(*card_type)),
                None => false,
            })
        }
        // CR 110.4: distinct-permanent-type check ignores non-permanent card
        // types (Kindred/Tribal etc.), so only permanent types are inserted.
        SharedQuality::PermanentType => {
            let mut seen = std::collections::HashSet::new();
            chosen.iter().all(|id| match state.objects.get(id) {
                Some(obj) => obj
                    .card_types
                    .core_types
                    .iter()
                    .filter(|card_type| card_type.is_permanent_type())
                    .all(|card_type| seen.insert(*card_type)),
                None => false,
            })
        }
        SharedQuality::CreatureType => {
            distinct_string_sets(state, chosen, |obj| obj.card_types.subtypes.clone())
        }
        // CR 709.4b: combined colors off the stack for a split card.
        SharedQuality::Color => distinct_string_sets(state, chosen, |obj| {
            obj.effective_colors()
                .iter()
                .map(|color| format!("{color:?}"))
                .collect()
        }),
        SharedQuality::LandType => distinct_string_sets(state, chosen, |obj| {
            obj.card_types
                .subtypes
                .iter()
                .filter(|subtype| is_land_subtype(subtype))
                .cloned()
                .collect()
        }),
    }
}

fn distinct_string_sets(
    state: &GameState,
    chosen: &[crate::types::identifiers::ObjectId],
    values: impl Fn(&crate::game::game_object::GameObject) -> Vec<String>,
) -> bool {
    let mut seen = std::collections::HashSet::new();
    chosen.iter().all(|id| match state.objects.get(id) {
        Some(obj) => values(obj).into_iter().all(|value| seen.insert(value)),
        None => false,
    })
}

fn search_filter_has_stated_quality(filter: &TargetFilter) -> bool {
    match filter {
        TargetFilter::Any | TargetFilter::None => false,
        TargetFilter::Typed(typed) => {
            typed.has_meaningful_type_constraint() || typed.controller.is_some()
        }
        TargetFilter::Or { filters } | TargetFilter::And { filters } => {
            filters.iter().any(search_filter_has_stated_quality)
        }
        TargetFilter::Not { filter } => search_filter_has_stated_quality(filter),
        _ => true,
    }
}

/// CR 701.23b: a search of a hidden zone for a stated quality needn't find a card there.
/// CR 400.2: a graveyard is public, so a match in it must be found.
/// One flag is enough because every multi-zone search for one description with a stated quality
/// and an exact count has count 1 (Doomsday's five cards state no quality). This flag does not
/// bound a search for several descriptions: its `MatchEachFilter` constraint lets any of them stay
/// unfilled, also with a match in the graveyard (ruling on Nissa's Encouragement, 2017-07-14: "You
/// can find any or all of the cards listed", even none).
fn allows_partial_find(filter: &TargetFilter, zones: &[Zone], graveyard_match: bool) -> bool {
    !graveyard_match
        && zones
            .iter()
            .any(|zone| matches!(zone, Zone::Library | Zone::Hand))
        && search_filter_has_stated_quality(filter)
}

#[derive(Clone)]
pub(crate) struct PreparedEffectiveSearch {
    pub searcher: PlayerId,
    pub effective_library_owner: Option<PlayerId>,
    pub candidates: Vec<ObjectIncarnationRef>,
    pub filter: TargetFilter,
    pub count: usize,
    pub reveal: bool,
    pub up_to: bool,
    pub allows_partial_find: bool,
    pub constraint: SearchSelectionConstraint,
    pub ordering_hint: SearchOrderingHint,
    pub split: Option<crate::types::game_state::ResolvedSearchSplit>,
    pub active_search: Option<ActiveLibrarySearch>,
    pub hidden_event: Option<GameEvent>,
    pub decision: ActiveSearchDecisionControl,
}

/// CR 401.4 + CR 608.2c: Report ordered selection only when every reachable
/// continuation path places the complete selected set on top and no later
/// instruction destroys that order.
pub(crate) fn search_ordering_hint(
    state: &GameState,
    ability: &ResolvedAbility,
    selection_limit: usize,
) -> SearchOrderingHint {
    let Some(continuation) = ability.sub_ability.as_deref() else {
        return SearchOrderingHint::Unordered;
    };
    let outcomes = search_ordering_outcomes(
        state,
        continuation,
        SearchDisposition {
            selected_targets_bound: true,
            ordering: SearchOrderingHint::Unordered,
            searched_library_owner: known_search_library_owner(ability),
            selection_limit,
        },
    );
    if outcomes
        .iter()
        .all(|outcome| matches!(outcome.ordering, SearchOrderingHint::OrderedToLibraryTop))
    {
        SearchOrderingHint::OrderedToLibraryTop
    } else {
        SearchOrderingHint::Unordered
    }
}

#[derive(Clone, Copy)]
struct SearchDisposition {
    selected_targets_bound: bool,
    ordering: SearchOrderingHint,
    searched_library_owner: Option<PlayerId>,
    selection_limit: usize,
}

fn known_search_library_owner(ability: &ResolvedAbility) -> Option<PlayerId> {
    // The first announced player need not be the declared one, and naming it needs state.
    if matches!(
        &ability.effect,
        Effect::SearchLibrary {
            target_player: Some(filter),
            ..
        } if filter.names_one_player()
    ) {
        return None;
    }
    if let Some(player) = ability.targets.iter().find_map(|target| match target {
        TargetRef::Player(player) => Some(*player),
        TargetRef::Object(_) => None,
    }) {
        return Some(player);
    }
    match &ability.effect {
        Effect::SearchLibrary {
            target_player: None,
            ..
        }
        | Effect::SearchLibrary {
            target_player: Some(TargetFilter::Controller),
            ..
        } => Some(ability.controller),
        _ => None,
    }
}

fn known_shuffle_player(ability: &ResolvedAbility, target: &TargetFilter) -> Option<PlayerId> {
    match target {
        TargetFilter::Controller => Some(ability.controller),
        TargetFilter::OriginalController => {
            Some(ability.original_controller.unwrap_or(ability.controller))
        }
        target if !target.is_context_ref() => {
            ability.targets.iter().find_map(|target| match target {
                TargetRef::Player(player) => Some(*player),
                TargetRef::Object(_) => None,
            })
        }
        _ => None,
    }
}

fn search_ordering_outcomes(
    state: &GameState,
    current: &ResolvedAbility,
    incoming: SearchDisposition,
) -> Vec<SearchDisposition> {
    if current.condition.is_some() {
        let mut outcomes = search_ordering_after_condition(state, current, incoming);
        outcomes.extend(condition_false_search_ordering_outcomes(
            state, current, incoming,
        ));
        return outcomes;
    }
    search_ordering_after_condition(state, current, incoming)
}

fn search_ordering_after_condition(
    state: &GameState,
    current: &ResolvedAbility,
    incoming: SearchDisposition,
) -> Vec<SearchDisposition> {
    if current.optional {
        let mut outcomes = search_ordering_after_optional(state, current, incoming);
        outcomes.extend(optional_decline_search_ordering_outcomes(
            state, current, incoming,
        ));
        if current.optional_for.is_some() {
            outcomes.push(incoming);
        }
        return outcomes;
    }
    search_ordering_after_optional(state, current, incoming)
}

fn search_ordering_after_optional(
    state: &GameState,
    current: &ResolvedAbility,
    incoming: SearchDisposition,
) -> Vec<SearchDisposition> {
    if current.unless_pay.is_some() {
        let mut outcomes = executed_search_ordering_outcomes(state, current, incoming);
        outcomes.push(incoming);
        return outcomes;
    }
    executed_search_ordering_outcomes(state, current, incoming)
}

fn executed_search_ordering_outcomes(
    state: &GameState,
    current: &ResolvedAbility,
    mut disposition: SearchDisposition,
) -> Vec<SearchDisposition> {
    match &current.effect {
        Effect::SearchLibrary { .. } => {
            // A nested search replaces the continuation's bound targets with
            // its own found set at the next SearchChoice boundary.
            disposition.selected_targets_bound = false;
            disposition.ordering = SearchOrderingHint::Unordered;
        }
        Effect::PutAtLibraryPosition {
            target,
            count,
            position,
            arranger: _,
        } if disposition.selected_targets_bound => {
            let places_all_selected = match count {
                QuantityExpr::Fixed { value: 0 } => true,
                QuantityExpr::Fixed { value } => {
                    usize::try_from(*value).is_ok_and(|count| count >= disposition.selection_limit)
                }
                _ => false,
            };
            disposition.ordering =
                if matches!(target, TargetFilter::Any | TargetFilter::ParentTarget)
                    && places_all_selected
                    && matches!(position, LibraryPosition::Top)
                {
                    SearchOrderingHint::OrderedToLibraryTop
                } else {
                    SearchOrderingHint::Unordered
                };
        }
        Effect::ChangeZone { .. }
        | Effect::ChangeZoneAll { .. }
        | Effect::PutOnTopOrBottom { .. }
            if disposition.selected_targets_bound =>
        {
            disposition.ordering = SearchOrderingHint::Unordered;
        }
        Effect::Shuffle { target } => {
            let preserves_order = matches!(target, TargetFilter::TrackedSet { .. })
                || matches!(
                    (
                        disposition.searched_library_owner,
                        known_shuffle_player(current, target),
                    ),
                    (Some(searched), Some(shuffled)) if searched != shuffled
                );
            if !preserves_order {
                disposition.ordering = SearchOrderingHint::Unordered;
            }
        }
        _ => {}
    }

    continue_search_ordering(state, current.sub_ability.as_deref(), disposition)
}

fn condition_false_search_ordering_outcomes(
    state: &GameState,
    current: &ResolvedAbility,
    incoming: SearchDisposition,
) -> Vec<SearchDisposition> {
    if let Some(branch) = current.else_ability.as_deref() {
        return continue_search_ordering(state, Some(branch), incoming);
    }
    if let Some(sub) = current.sub_ability.as_deref() {
        if super::sub_outlives_false_parent_gate(sub)
            || (sub.sub_link == SubAbilityLink::SequentialSibling && sub.condition.is_none())
        {
            return continue_search_ordering(state, Some(sub), incoming);
        }
    }
    vec![incoming]
}

fn optional_decline_search_ordering_outcomes(
    state: &GameState,
    current: &ResolvedAbility,
    mut incoming: SearchDisposition,
) -> Vec<SearchDisposition> {
    let Some(branch) = super::optional_decline_branch(state, current) else {
        return vec![incoming];
    };
    incoming.selected_targets_bound = incoming.selected_targets_bound
        && super::can_inherit_parent_targets(&branch)
        && super::effect_refs_parent_target(&branch.effect);
    search_ordering_outcomes(state, &branch, incoming)
}

fn continue_search_ordering(
    state: &GameState,
    next: Option<&ResolvedAbility>,
    mut disposition: SearchDisposition,
) -> Vec<SearchDisposition> {
    let Some(next) = next else {
        return vec![disposition];
    };
    disposition.selected_targets_bound =
        disposition.selected_targets_bound && super::can_inherit_parent_targets(next);
    search_ordering_outcomes(state, next, disposition)
}

/// Bind the search's participants and apply the same prohibition for an
/// optional offer and for execution.
fn search_participants(
    state: &GameState,
    ability: &ResolvedAbility,
    target_player: Option<&TargetFilter>,
    source_zones: &[Zone],
) -> Option<(PlayerId, PlayerId, bool)> {
    let searched_zone_owner = match target_player {
        // CR 608.2b: a declared player with no legal referent has no library to search.
        Some(filter) if filter.names_one_player() => {
            super::resolve_player_for_context_ref(state, ability, filter)?
        }
        Some(filter) if super::declared_player_slot_is_empty(state, ability, filter) => {
            return None;
        }
        Some(filter) => resolve_library_owner(state, ability, filter),
        None => ability.controller,
    };
    let searcher = match target_player {
        Some(filter) if searcher_is_library_owner(filter) => searched_zone_owner,
        _ => ability.controller,
    };
    let cause_controller = ability.cause_controller();
    let library_prohibited = source_zones.contains(&Zone::Library)
        && is_library_search_prohibited(state, searcher, searched_zone_owner, cause_controller);
    Some((searcher, searched_zone_owner, library_prohibited))
}

/// CR 701.23a + CR 608.2c + CR 110.2a: Bind a split destination's players
/// against the search's own ability, once, as the search is prepared.
///
/// CR 109.5 + CR 603.3a: "under your control" names the resolving ability's
/// controller — not the participant searching under a per-player rebind, and
/// not whoever controls the source by now (a stolen or departed Rootweaver
/// Druid's trigger is still its original controller's). "Under their control"
/// (`ControllerRef::ScopedPlayer`) names the participant this search is bound
/// to. The bound seats then ride the `SearchChoice` and every later stage
/// unchanged (see [`ResolvedSearchSplit`]).
fn resolve_search_split(
    state: &GameState,
    ability: &ResolvedAbility,
    split: &SearchDestinationSplit,
) -> Result<ResolvedSearchSplit, EffectError> {
    let you = ability.cause_controller();
    let bind = |pile: &str, controller: Option<&ControllerRef>| match controller {
        None => Ok(None),
        Some(controller) => crate::game::filter::controller_ref_player(
            state,
            ability.source_id,
            Some(you),
            Some(ability),
            controller,
        )
        .map(Some)
        .ok_or_else(|| {
            EffectError::InvalidParam(format!(
                "CR 110.2a: SearchLibrary.split {pile} controller {controller:?} \
                 names no player in this context"
            ))
        }),
    };
    Ok(ResolvedSearchSplit {
        primary_destination: split.primary_destination,
        primary_count: split.primary_count,
        primary_enter_tapped: split.primary_enter_tapped,
        primary_enters_under: bind("primary", split.primary_enters_under.as_ref())?,
        rest_destination: split.rest_destination,
        rest_enter_tapped: split.rest_enter_tapped,
        rest_enters_under: bind("rest", split.rest_enters_under.as_ref())?,
    })
}

/// CR 608.2b + CR 608.2h: the caster fallback is not evidence of a bound referent.
pub(in crate::game) fn offered_search_participants(
    state: &GameState,
    ability: &ResolvedAbility,
) -> Option<(PlayerId, PlayerId)> {
    let Effect::SearchLibrary {
        target_player,
        source_zones,
        ..
    } = &ability.effect
    else {
        return None;
    };
    let (searcher, owner, prohibited) =
        search_participants(state, ability, target_player.as_ref(), source_zones)?;
    let bound = match target_player {
        None => ability.controller,
        Some(TargetFilter::Player) => known_search_library_owner(ability)?,
        Some(TargetFilter::ParentTargetController) => {
            crate::game::ability_utils::parent_target_controller(ability, state)?
        }
        Some(_) => return None,
    };
    (!prohibited && owner == bound).then_some((searcher, owner))
}

pub(super) fn optional_search_is_infeasible(state: &GameState, ability: &ResolvedAbility) -> bool {
    let Effect::SearchLibrary {
        target_player,
        source_zones,
        ..
    } = &ability.effect
    else {
        return false;
    };
    search_participants(state, ability, target_player.as_ref(), source_zones).is_none_or(
        |(_, _, library_prohibited)| {
            library_prohibited && source_zones.iter().all(|zone| *zone == Zone::Library)
        },
    )
}

/// The non-empty sets of `zones`, largest first, each in `zones` order.
fn zone_subsets(zones: &[Zone]) -> Vec<Vec<Zone>> {
    let mut subsets: Vec<Vec<Zone>> = zones.iter().fold(vec![Vec::new()], |sets, zone| {
        sets.into_iter()
            .flat_map(|set| {
                let mut with_zone = set.clone();
                with_zone.push(*zone);
                [with_zone, set]
            })
            .collect()
    });
    subsets.retain(|set| !set.is_empty());
    // Stable sort: sets of one size keep the listed-zone order.
    subsets.sort_by_key(|set| std::cmp::Reverse(set.len()));
    subsets
}

fn zone_choice_description(zones: &[Zone]) -> String {
    let labels: Vec<_> = zones
        .iter()
        .map(|zone| crate::game::derived_views::zone_label(Some(*zone)))
        .collect();
    match labels.as_slice() {
        [first, second] => format!("Search {first} and {second}"),
        [init @ .., last] if !init.is_empty() => {
            format!("Search {}, and {last}", init.join(", "))
        }
        _ => format!("Search {}", labels.concat()),
    }
}

/// CR 608.2d: "and/or" has the searcher choose which listed zones to search while
/// applying the effect. Opens that choice and returns true when there is one; a
/// prohibited library is an impossible option and is not offered. The open search
/// travels as the prompt's continuation and the chosen branch only supplies the
/// zones (see [`with_chosen_zones`]). The first branch searches every offered zone.
pub(super) fn offer_zone_choice(state: &mut GameState, ability: &ResolvedAbility) -> bool {
    let Effect::SearchLibrary {
        target_player,
        source_zones,
        zone_selection: SearchZoneSelection::AnyListed,
        ..
    } = &ability.effect
    else {
        return false;
    };
    let Some((searcher, _, library_prohibited)) =
        search_participants(state, ability, target_player.as_ref(), source_zones)
    else {
        return false;
    };
    let zones: Vec<_> = source_zones
        .iter()
        .copied()
        .filter(|zone| !(library_prohibited && *zone == Zone::Library))
        .collect();
    if zones.len() < 2 {
        return false;
    }
    let branches = zone_subsets(&zones)
        .into_iter()
        .map(|subset| {
            let description = zone_choice_description(&subset);
            let mut effect = ability.effect.clone();
            if let Effect::SearchLibrary {
                source_zones,
                zone_selection,
                ..
            } = &mut effect
            {
                *source_zones = subset;
                *zone_selection = SearchZoneSelection::EveryListed;
            }
            let mut branch = AbilityDefinition::new(ability.kind, effect);
            branch.description = Some(description);
            branch
        })
        .collect();
    let trigger_context = ResolvingTriggerContext::capture(state);
    super::choose_one_of::prompt_next(
        state,
        super::choose_one_of::PromptRequest {
            controller: ability.controller,
            source_id: ability.source_id,
            branches,
            parent_occurrences: ParentTargetOccurrences::of(ability),
            context: ability.context.clone(),
            continuation: Some(Box::new(ability.clone())),
            trigger_context,
            replacement_applied: ability.replacement_applied.clone(),
            players: vec![searcher],
        },
    );
    true
}

/// The open search narrowed to the zones of a chosen branch, when `open` is a
/// search awaiting its zone choice and `branch` is one of its options.
pub(super) fn with_chosen_zones(
    open: &ResolvedAbility,
    branch: &AbilityDefinition,
) -> Option<ResolvedAbility> {
    if !matches!(
        open.effect,
        Effect::SearchLibrary {
            zone_selection: SearchZoneSelection::AnyListed,
            ..
        }
    ) {
        return None;
    }
    let Effect::SearchLibrary {
        source_zones: chosen,
        zone_selection: SearchZoneSelection::EveryListed,
        ..
    } = branch.effect.as_ref()
    else {
        return None;
    };
    let mut resolved = open.clone();
    if let Effect::SearchLibrary {
        source_zones,
        zone_selection,
        ..
    } = &mut resolved.effect
    {
        *source_zones = chosen.clone();
        *zone_selection = SearchZoneSelection::EveryListed;
    }
    Some(resolved)
}

/// Whether `waiting_for` is the choice of which zones to search.
pub fn is_zone_choice(waiting_for: &WaitingFor) -> bool {
    matches!(
        waiting_for,
        WaitingFor::ChooseOneOfBranch {
            branches,
            continuation: Some(open),
            ..
        } if branches
            .iter()
            .all(|branch| with_chosen_zones(open, branch).is_some())
    )
}

/// CR 701.23a + CR 701.23i: compute one effective search from immutable game
/// state. Scoped/APNAP preparation calls this for every participant against the
/// same snapshot and commits the complete group only after all preparations
/// succeed; ordinary search resolution applies the same prepared value once.
pub(crate) fn prepare_effective_search(
    state: &GameState,
    ability: &ResolvedAbility,
) -> Result<Option<PreparedEffectiveSearch>, EffectError> {
    let (filter, count, reveal, target_player, up_to, constraint, split, source_zones) =
        match &ability.effect {
            Effect::SearchLibrary {
                filter,
                count,
                reveal,
                target_player,
                selection_constraint,
                split,
                zone_selection: _,
                source_zones,
            } => {
                let (inner, up_to) = count.peel_up_to();
                (
                    filter.clone(),
                    resolve_quantity_with_targets(state, inner, ability).max(0) as usize,
                    *reveal,
                    target_player.clone(),
                    up_to,
                    selection_constraint.clone(),
                    split.clone(),
                    source_zones.clone(),
                )
            }
            _ => {
                return Err(EffectError::InvalidParam(
                    "expected SearchLibrary".to_string(),
                ))
            }
        };
    let Some((searcher, searched_zone_owner, library_prohibited)) =
        search_participants(state, ability, target_player.as_ref(), &source_zones)
    else {
        return Ok(None);
    };
    let effective_zones: Vec<_> = source_zones
        .into_iter()
        .filter(|zone| !(library_prohibited && *zone == Zone::Library))
        .collect();
    if effective_zones.is_empty() {
        return Ok(None);
    }
    let searched_library = effective_zones.contains(&Zone::Library);
    let owner = state
        .players
        .iter()
        .find(|player| player.id == searched_zone_owner)
        .ok_or(EffectError::PlayerNotFound)?;
    let top_limit = library_search_top_limit(state, searcher);
    let mut all_ids = Vec::new();
    let mut looked_at = Vec::new();
    let mut viewed_cards = Vec::new();
    for zone in &effective_zones {
        let zone_ids: Vec<_> = match zone {
            Zone::Library => match top_limit {
                Some(limit) => state
                    .library_of(owner.id)
                    .iter()
                    .take(limit as usize)
                    .copied()
                    .collect(),
                None => state.library_of(owner.id).iter().copied().collect(),
            },
            Zone::Graveyard => state.graveyard_of(owner.id).iter().copied().collect(),
            Zone::Hand => owner.hand.iter().copied().collect(),
            _ => Vec::new(),
        };
        if matches!(zone, Zone::Hand | Zone::Library) {
            for id in &zone_ids {
                if let Some(object) = state.objects.get(id) {
                    looked_at.push((
                        searched_zone_owner,
                        *zone,
                        ObjectIncarnationRef::from_object(object),
                    ));
                    viewed_cards.push(crate::game::visibility::capture_library_search_card_view(
                        object,
                    ));
                }
            }
        }
        all_ids.extend(zone_ids);
    }
    let context = FilterContext::from_ability(ability);
    let candidates: Vec<_> = all_ids
        .into_iter()
        .filter(|id| matches_target_filter_in_owner_zone(state, *id, &filter, &context))
        .filter_map(|id| {
            state
                .objects
                .get(&id)
                .map(ObjectIncarnationRef::from_object)
        })
        .collect();
    let graveyard_match = candidates.iter().any(|candidate| {
        state
            .objects
            .get(&candidate.object_id)
            .is_some_and(|object| object.zone == Zone::Graveyard)
    });
    // CR 724.1a + CR 724.5: choose the newest applicable player-control effect
    // before exposing hidden information, then use the same snapshotted
    // controller for both audience and decision authority.
    let effective_library_owner = searched_library.then_some(searched_zone_owner);
    let controller = crate::game::turn_control::library_search_decision_controller(
        state,
        searcher,
        effective_library_owner,
    );
    let learned_audience =
        crate::game::turn_control::decision_audience_for_controller(searcher, controller);
    let has_hidden_view = !looked_at.is_empty();
    let active_search = has_hidden_view
        .then(|| {
            ActiveLibrarySearch::try_new(
                searcher,
                searched_zone_owner,
                searched_library.then_some(searched_zone_owner),
                learned_audience.clone(),
                looked_at,
            )
        })
        .transpose()
        .map_err(|error| EffectError::InvalidParam(error.to_string()))?;
    let hidden_event = has_hidden_view.then_some(GameEvent::HiddenSearchViewed {
        searcher,
        cards: viewed_cards,
        audience: learned_audience,
    });
    Ok(Some(PreparedEffectiveSearch {
        searcher,
        effective_library_owner,
        candidates,
        filter: filter.clone(),
        count,
        reveal,
        up_to,
        allows_partial_find: allows_partial_find(&filter, &effective_zones, graveyard_match),
        constraint,
        split: split
            .as_ref()
            .map(|split| resolve_search_split(state, ability, split))
            .transpose()?,
        active_search,
        hidden_event,
        ordering_hint: search_ordering_hint(state, ability, count),
        decision: ActiveSearchDecisionControl {
            searcher,
            searched_zone_owner,
            authority: ActiveSearchDecisionAuthority::LatchedController { controller },
        },
    }))
}

/// CR 701.23a + CR 401.2: Search a library — look through it, find card(s) matching criteria, then shuffle.
/// CR 401.2: Libraries are normally face-down; searching is an exception that lets a player look through cards.
pub fn resolve(
    state: &mut GameState,
    ability: &ResolvedAbility,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    if state.pending_scoped_library_search.is_some()
        || !state.active_library_searches.is_empty()
        || !state.active_search_decision_controls.is_empty()
    {
        return Err(EffectError::SearchAlreadyActive);
    }
    state.last_searched_zone_owner = None;
    let Some(prepared) = prepare_effective_search(state, ability)? else {
        // CR 101.2 + CR 608.2b + CR 608.2c: a search that can't happen supplies no card either.
        state.last_parent_target_missing_reason = Some(ParentTargetMissingReason::SearchLibrary);
        events.push(GameEvent::EffectResolved {
            kind: EffectKind::SearchLibrary,
            source_id: ability.source_id,
            subject: None,
        });
        return Ok(());
    };
    // CR 701.23a + CR 608.2c: hand the prepared searched-zone owner to a
    // synchronously completed search's tail; a SearchChoice's tail reads the
    // same value from the decision control inserted below.
    state.last_searched_zone_owner = Some(prepared.decision.searched_zone_owner);
    if prepared.effective_library_owner.is_some() {
        events.push(GameEvent::PlayerPerformedAction {
            player_id: prepared.searcher,
            action: PlayerActionKind::SearchedLibrary,
            look_count: None,
            scry_bottom_count: None,
            scry_top_count: None,
        });
        state
            .players_who_searched_library_this_turn
            .insert(prepared.searcher);
    }
    if let Some(search) = prepared.active_search.clone() {
        state.active_library_searches.insert(search);
    }
    if let Some(event) = prepared.hidden_event.clone() {
        events.push(event);
    }
    if prepared.candidates.is_empty() {
        // CR 701.23a + CR 701.23b + CR 608.2c: The completed search supplied
        // no card for a following "it" / "that card" instruction.
        state.last_parent_target_missing_reason = Some(ParentTargetMissingReason::SearchLibrary);
        // CR 608.2c: A second search owns its result, including an empty one.
        // The ordinary postlude allocates the unbound case; an already-bound
        // chain needs a fresh set before that postlude can union its result.
        if state.chain_tracked_set_id.is_some()
            && super::resolution_next_needs_tracked_set(state, ability)
        {
            super::publish_fresh_tracked_set(state, Vec::new());
        }
        // CR 701.23b: A player searching a hidden zone isn't required to find
        // cards even if they're present ("fail to find"). Resolve immediately.
        events.push(GameEvent::EffectResolved {
            kind: EffectKind::SearchLibrary,
            source_id: ability.source_id,
            subject: None,
        });
        state.active_library_searches.remove(&prepared.searcher);
        return Ok(());
    }
    state.set_waiting_for(WaitingFor::SearchChoice {
        player: prepared.searcher,
        library_owner: prepared.effective_library_owner,
        cards: prepared
            .candidates
            .iter()
            .map(|identity| identity.object_id)
            .collect(),
        count: prepared.count.min(prepared.candidates.len()),
        reveal: prepared.reveal,
        up_to: prepared.up_to,
        allows_partial_find: prepared.allows_partial_find,
        constraint: prepared.constraint,
        ordering_hint: prepared.ordering_hint,
        split: prepared.split,
    });
    state
        .active_search_decision_controls
        .insert(prepared.decision);

    events.push(GameEvent::EffectResolved {
        kind: EffectKind::SearchLibrary,
        source_id: ability.source_id,
        subject: None,
    });

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::zones::create_object;
    use crate::types::ability::{
        AbilityCondition, AbilityCost, Comparator, FilterProp, QuantityExpr, QuantityRef,
        SearchDestinationSplit, TypeFilter, TypedFilter, UnlessPayModifier,
    };
    use crate::types::card_type::CoreType;
    use crate::types::identifiers::{CardId, ObjectId};
    use crate::types::mana::ManaCost;
    use crate::types::player::PlayerId;
    use crate::types::zones::Zone;

    #[test]
    fn distinct_subset_accepts_only_distinct_offered_objects_without_reordering() {
        let mut state = GameState::new_two_player(42);
        let a = add_library_creature(&mut state, 1, PlayerId(0), "Same name");
        let b = add_library_creature(&mut state, 2, PlayerId(0), "Same name");
        let c = add_library_creature(&mut state, 3, PlayerId(0), "Third");
        let foreign = add_library_creature(&mut state, 4, PlayerId(1), "Same name");
        let offered = [a, b, c];
        assert!(selection_is_distinct_subset(&[], &[]));
        assert!(selection_is_distinct_subset(&[], &offered));
        let chosen = [c, a, b];
        assert!(selection_is_distinct_subset(&chosen, &offered));
        for invalid in [vec![a, a], vec![a, b, a], vec![a, foreign]] {
            assert!(!selection_is_distinct_subset(&invalid, &offered));
        }
        assert!(!selection_is_distinct_subset(&[a], &[]));
    }

    /// Supplemental typed producer, not a real-card support claim.
    #[test]
    fn ordinary_submission_retains_printed_constraint_after_structural_validation() {
        use crate::game::engine::{apply_as_current, EngineError};
        use crate::types::actions::GameAction;
        let mut state = GameState::new_two_player(42);
        let a = add_library_creature_with_cmc(&mut state, 1, PlayerId(0), "Small", 2);
        let b = add_library_creature_with_cmc(&mut state, 2, PlayerId(0), "Mid", 4);
        let c = add_library_creature_with_cmc(&mut state, 3, PlayerId(0), "Large", 5);
        let mut search = make_search_ability(TargetFilter::Any, 2);
        let Effect::SearchLibrary {
            selection_constraint,
            ..
        } = &mut search.effect
        else {
            unreachable!()
        };
        *selection_constraint = SearchSelectionConstraint::TotalManaValue {
            comparator: Comparator::LE,
            value: 6,
        };
        resolve(&mut state, &search, &mut Vec::new()).unwrap();
        let WaitingFor::SearchChoice { cards, .. } = &state.waiting_for else {
            panic!("typed producer must prompt")
        };
        assert!(selection_is_distinct_subset(&[a, c], cards));
        let before = serde_json::to_value(&state).unwrap();
        // CR 608.2c: structural legality does not override a printed set constraint.
        assert!(matches!(
            apply_as_current(&mut state, GameAction::SelectCards { cards: vec![a, c] }),
            Err(EngineError::InvalidAction(_))
        ));
        assert_eq!(serde_json::to_value(&state).unwrap(), before);
        apply_as_current(&mut state, GameAction::SelectCards { cards: vec![a, b] }).unwrap();
        assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
        assert!(state.active_library_searches.is_empty());
        assert!([a, b, c]
            .iter()
            .all(|id| state.objects[id].zone == Zone::Library));
    }

    /// CR 701.23a + CR 701.23b + CR 608.2c: Completion without candidates
    /// publishes a missing object even when the synchronous search has a split destination.
    #[test]
    fn missing_referent_no_candidate_search_stamps_the_transient_relay() {
        for split_destination in [false, true] {
            let mut state = GameState::new_two_player(7);
            let mut ability = make_search_ability(TargetFilter::Any, 1);
            let Effect::SearchLibrary { split, .. } = &mut ability.effect else {
                unreachable!("the fixture is a search");
            };
            *split = split_destination.then_some(SearchDestinationSplit {
                primary_destination: Zone::Battlefield,
                primary_count: 1,
                primary_enter_tapped: crate::types::zones::EtbTapState::Tapped,
                primary_enters_under: None,
                rest_destination: Zone::Hand,
                rest_enters_under: None,
                rest_enter_tapped: crate::types::zones::EtbTapState::Unspecified,
            });
            assert_eq!(split.is_some(), split_destination);
            if let Some(split) = split {
                assert_eq!(split.primary_destination, Zone::Battlefield);
                assert_eq!(split.primary_count, 1);
                assert_eq!(
                    split.primary_enter_tapped,
                    crate::types::zones::EtbTapState::Tapped
                );
                assert_eq!(split.rest_destination, Zone::Hand);
            }
            let mut events = Vec::new();
            resolve(&mut state, &ability, &mut events).unwrap();
            assert_eq!(
                state.last_parent_target_missing_reason,
                Some(ParentTargetMissingReason::SearchLibrary)
            );
            assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
            assert!(state.active_library_searches.is_empty());
            assert!(state.active_search_decision_controls.is_empty());
            assert!(state.pending_search_found_batch.is_none());
            assert!(state.resolution_stack.is_empty());
            assert!(!matches!(
                state.waiting_for,
                WaitingFor::SearchChoice { .. } | WaitingFor::SearchPartitionChoice { .. }
            ));
            assert!(events.iter().any(|e| matches!(
                e,
                GameEvent::PlayerPerformedAction {
                    action: PlayerActionKind::SearchedLibrary,
                    ..
                }
            )));
            assert!(events.iter().any(|e| matches!(
                e,
                GameEvent::EffectResolved {
                    kind: EffectKind::SearchLibrary,
                    ..
                }
            )));
        }
    }

    fn make_search_ability(filter: TargetFilter, count: i32) -> ResolvedAbility {
        ResolvedAbility::new(
            Effect::SearchLibrary {
                filter,
                count: QuantityExpr::Fixed { value: count },
                reveal: false,
                target_player: None,
                selection_constraint: SearchSelectionConstraint::None,
                split: None,
                zone_selection: Default::default(),
                source_zones: vec![crate::types::zones::Zone::Library],
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        )
    }

    /// CR 109.5 + CR 110.2a + CR 603.3a: a per-opponent split search binds
    /// "under your control" to the resolving ability's controller and "under
    /// their control" to the participant — not to the participant now acting
    /// for the ability, and not to whoever controls the source by now. Each
    /// pile keeps its own tapped state (CR 110.5b). Unnamed piles stay `None`.
    #[test]
    fn split_binds_you_to_the_abilitys_controller_and_their_to_the_participant() {
        use crate::types::format::FormatConfig;
        use crate::types::zones::EtbTapState;
        let mut state = GameState::new(FormatConfig::standard(), 3, 42);
        let source = create_object(
            &mut state,
            CardId(100),
            PlayerId(0),
            "Split search source".to_string(),
            Zone::Battlefield,
        );
        let mut template = make_search_ability(TargetFilter::Any, 3);
        template.source_id = source;
        let split = SearchDestinationSplit {
            primary_destination: Zone::Battlefield,
            primary_count: 1,
            primary_enter_tapped: EtbTapState::Tapped,
            primary_enters_under: Some(ControllerRef::You),
            rest_destination: Zone::Battlefield,
            rest_enters_under: Some(ControllerRef::ScopedPlayer),
            rest_enter_tapped: EtbTapState::Tapped,
        };
        // The source changes hands before the ability resolves (CR 603.3a:
        // the trigger stays its original controller's).
        for source_controller in [PlayerId(0), PlayerId(2)] {
            let object = state.objects.get_mut(&source).expect("source exists");
            object.controller = source_controller;
            object.base_controller = Some(source_controller);
            for participant in [PlayerId(1), PlayerId(2)] {
                let bound =
                    crate::game::effects::bind_scoped_seat(&template, PlayerId(0), participant);
                assert_eq!(bound.controller, participant, "the participant acts");
                let resolved =
                    resolve_search_split(&state, &bound, &split).expect("both piles name a player");
                assert_eq!(
                    (resolved.primary_enters_under, resolved.rest_enters_under),
                    (Some(PlayerId(0)), Some(participant)),
                    "participant {participant:?}, source controlled by {source_controller:?}"
                );
                assert!(resolved.primary_enter_tapped.is_tapped());
                assert!(resolved.rest_enter_tapped.is_tapped());
            }
        }
        let unnamed = SearchDestinationSplit {
            primary_enters_under: None,
            rest_destination: Zone::Hand,
            rest_enters_under: None,
            rest_enter_tapped: EtbTapState::Unspecified,
            ..split
        };
        let resolved = resolve_search_split(&state, &template, &unnamed).unwrap();
        assert_eq!(resolved.primary_enters_under, None);
        assert_eq!(resolved.rest_enters_under, None);
        assert!(!resolved.rest_enter_tapped.is_tapped());
    }

    fn make_search_ability_up_to(filter: TargetFilter, count: i32) -> ResolvedAbility {
        // CR 107.1c: "any number of" / "up to N" — searcher picks 0..=count.
        ResolvedAbility::new(
            Effect::SearchLibrary {
                filter,
                count: QuantityExpr::up_to(QuantityExpr::Fixed { value: count }),
                reveal: false,
                target_player: None,
                selection_constraint: SearchSelectionConstraint::None,
                split: None,
                zone_selection: Default::default(),
                source_zones: vec![crate::types::zones::Zone::Library],
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        )
    }

    #[test]
    fn ordering_hint_accepts_fixed_one_for_a_one_card_search() {
        let state = GameState::new_two_player(42);
        let top = ResolvedAbility::new(
            Effect::PutAtLibraryPosition {
                target: TargetFilter::Any,
                count: QuantityExpr::Fixed { value: 1 },
                position: LibraryPosition::Top,
                arranger: None,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        let search = make_search_ability(TargetFilter::Any, 1).sub_ability(top);

        assert_eq!(
            search_ordering_hint(&state, &search, 1),
            SearchOrderingHint::OrderedToLibraryTop
        );
    }

    #[test]
    fn ordering_hint_accepts_fixed_two_for_a_two_card_search() {
        let state = GameState::new_two_player(42);
        let top = ResolvedAbility::new(
            Effect::PutAtLibraryPosition {
                target: TargetFilter::Any,
                count: QuantityExpr::Fixed { value: 2 },
                position: LibraryPosition::Top,
                arranger: None,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        let search = make_search_ability(TargetFilter::Any, 2).sub_ability(top);

        assert_eq!(
            search_ordering_hint(&state, &search, 2),
            SearchOrderingHint::OrderedToLibraryTop
        );
    }

    #[test]
    fn ordering_hint_rejects_fixed_one_for_a_two_card_search() {
        let state = GameState::new_two_player(42);
        let top = ResolvedAbility::new(
            Effect::PutAtLibraryPosition {
                target: TargetFilter::Any,
                count: QuantityExpr::Fixed { value: 1 },
                position: LibraryPosition::Top,
                arranger: None,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        let search = make_search_ability(TargetFilter::Any, 2).sub_ability(top);

        assert_eq!(
            search_ordering_hint(&state, &search, 2),
            SearchOrderingHint::Unordered
        );
    }

    #[test]
    fn ordering_hint_requires_every_branch_to_order_selected_cards_on_top() {
        let state = GameState::new_two_player(42);
        let bottom = ResolvedAbility::new(
            Effect::PutAtLibraryPosition {
                target: TargetFilter::Any,
                count: QuantityExpr::Fixed { value: 0 },
                position: LibraryPosition::Bottom,
                arranger: None,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        let mut conditional_top = ResolvedAbility::new(
            Effect::PutAtLibraryPosition {
                target: TargetFilter::Any,
                count: QuantityExpr::Fixed { value: 0 },
                position: LibraryPosition::Top,
                arranger: None,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        conditional_top.condition = Some(AbilityCondition::IsYourTurn);
        conditional_top.else_ability = Some(Box::new(bottom));
        let search = make_search_ability(TargetFilter::Any, 2).sub_ability(conditional_top);

        assert_eq!(
            search_ordering_hint(&state, &search, 2),
            SearchOrderingHint::Unordered
        );
    }

    #[test]
    fn ordering_hint_accepts_when_every_branch_orders_selected_cards_on_top() {
        let state = GameState::new_two_player(42);
        let else_top = ResolvedAbility::new(
            Effect::PutAtLibraryPosition {
                target: TargetFilter::Any,
                count: QuantityExpr::Fixed { value: 0 },
                position: LibraryPosition::Top,
                arranger: None,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        let mut conditional_top = else_top.clone();
        conditional_top.condition = Some(AbilityCondition::IsYourTurn);
        conditional_top.else_ability = Some(Box::new(else_top));
        let search = make_search_ability(TargetFilter::Any, 2).sub_ability(conditional_top);

        assert_eq!(
            search_ordering_hint(&state, &search, 2),
            SearchOrderingHint::OrderedToLibraryTop
        );
    }

    #[test]
    fn ordering_hint_preserves_top_order_across_unrelated_optional_instruction() {
        let state = GameState::new_two_player(42);
        let mut optional_life = ResolvedAbility::new(
            Effect::GainLife {
                amount: QuantityExpr::Fixed { value: 1 },
                player: TargetFilter::Controller,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        optional_life.optional = true;
        let top = ResolvedAbility::new(
            Effect::PutAtLibraryPosition {
                target: TargetFilter::Any,
                count: QuantityExpr::Fixed { value: 0 },
                position: LibraryPosition::Top,
                arranger: None,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        )
        .sub_ability(optional_life);
        let search = make_search_ability(TargetFilter::Any, 2).sub_ability(top);

        assert_eq!(
            search_ordering_hint(&state, &search, 2),
            SearchOrderingHint::OrderedToLibraryTop
        );
    }

    #[test]
    fn ordering_hint_is_unordered_when_unless_payment_skips_ordering_chain() {
        let state = GameState::new_two_player(42);
        let mut top = ResolvedAbility::new(
            Effect::PutAtLibraryPosition {
                target: TargetFilter::Any,
                count: QuantityExpr::Fixed { value: 0 },
                position: LibraryPosition::Top,
                arranger: None,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        top.sub_link = SubAbilityLink::SequentialSibling;
        let mut guarded = ResolvedAbility::new(
            Effect::GainLife {
                amount: QuantityExpr::Fixed { value: 1 },
                player: TargetFilter::Controller,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        )
        .sub_ability(top);
        guarded.unless_pay = Some(UnlessPayModifier {
            kind: Default::default(),
            cost: AbilityCost::Mana {
                cost: ManaCost::generic(1),
            },
            payer: TargetFilter::Controller,
        });
        let search = make_search_ability(TargetFilter::Any, 2).sub_ability(guarded);

        assert_eq!(
            search_ordering_hint(&state, &search, 2),
            SearchOrderingHint::Unordered
        );
    }

    #[test]
    fn ordering_hint_accounts_for_optional_decline_after_condition_succeeds() {
        let state = GameState::new_two_player(42);
        let else_top = ResolvedAbility::new(
            Effect::PutAtLibraryPosition {
                target: TargetFilter::Any,
                count: QuantityExpr::Fixed { value: 0 },
                position: LibraryPosition::Top,
                arranger: None,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        let mut conditional_optional_top = else_top.clone();
        conditional_optional_top.condition = Some(AbilityCondition::IsYourTurn);
        conditional_optional_top.optional = true;
        conditional_optional_top.else_ability = Some(Box::new(else_top));
        let search =
            make_search_ability(TargetFilter::Any, 2).sub_ability(conditional_optional_top);

        assert_eq!(
            search_ordering_hint(&state, &search, 2),
            SearchOrderingHint::Unordered
        );
    }

    #[test]
    fn ordering_hint_requires_optional_else_to_inherit_selected_targets() {
        let state = GameState::new_two_player(42);
        let top = ResolvedAbility::new(
            Effect::PutAtLibraryPosition {
                target: TargetFilter::Any,
                count: QuantityExpr::Fixed { value: 0 },
                position: LibraryPosition::Top,
                arranger: None,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        let mut optional = ResolvedAbility::new(
            Effect::GainLife {
                amount: QuantityExpr::Fixed { value: 1 },
                player: TargetFilter::Controller,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        )
        .sub_ability(top.clone());
        optional.optional = true;
        optional.else_ability = Some(Box::new(top));
        let search = make_search_ability(TargetFilter::Any, 2).sub_ability(optional);

        assert_eq!(
            search_ordering_hint(&state, &search, 2),
            SearchOrderingHint::Unordered
        );
    }

    #[test]
    fn ordering_hint_tracks_selected_cards_final_linear_placement() {
        let state = GameState::new_two_player(42);
        let bottom = ResolvedAbility::new(
            Effect::PutAtLibraryPosition {
                target: TargetFilter::Any,
                count: QuantityExpr::Fixed { value: 0 },
                position: LibraryPosition::Bottom,
                arranger: None,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        let top = ResolvedAbility::new(
            Effect::PutAtLibraryPosition {
                target: TargetFilter::Any,
                count: QuantityExpr::Fixed { value: 0 },
                position: LibraryPosition::Top,
                arranger: None,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        )
        .sub_ability(bottom);
        let search = make_search_ability(TargetFilter::Any, 2).sub_ability(top);

        assert_eq!(
            search_ordering_hint(&state, &search, 2),
            SearchOrderingHint::Unordered
        );
    }

    #[test]
    fn ordering_hint_is_unordered_when_later_shuffle_destroys_top_order() {
        let state = GameState::new_two_player(42);
        let shuffle = ResolvedAbility::new(
            Effect::Shuffle {
                target: TargetFilter::Controller,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        let top = ResolvedAbility::new(
            Effect::PutAtLibraryPosition {
                target: TargetFilter::Any,
                count: QuantityExpr::Fixed { value: 0 },
                position: LibraryPosition::Top,
                arranger: None,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        )
        .sub_ability(shuffle);
        let search = make_search_ability(TargetFilter::Any, 2).sub_ability(top);

        assert_eq!(
            search_ordering_hint(&state, &search, 2),
            SearchOrderingHint::Unordered
        );
    }

    #[test]
    fn ordering_hint_preserves_top_order_when_later_shuffle_targets_other_player() {
        let state = GameState::new_two_player(42);
        let shuffle = ResolvedAbility::new(
            Effect::Shuffle {
                target: TargetFilter::Opponent,
            },
            vec![TargetRef::Player(PlayerId(1))],
            ObjectId(100),
            PlayerId(0),
        );
        let top = ResolvedAbility::new(
            Effect::PutAtLibraryPosition {
                target: TargetFilter::Any,
                count: QuantityExpr::Fixed { value: 0 },
                position: LibraryPosition::Top,
                arranger: None,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        )
        .sub_ability(shuffle);
        let search = make_search_ability(TargetFilter::Any, 2).sub_ability(top);

        assert_eq!(
            search_ordering_hint(&state, &search, 2),
            SearchOrderingHint::OrderedToLibraryTop
        );
    }

    #[test]
    fn ordering_hint_preserves_no_continuation_and_nested_search_outcomes() {
        let state = GameState::new_two_player(42);
        let search = make_search_ability(TargetFilter::Any, 2);
        assert_eq!(
            search_ordering_hint(&state, &search, 2),
            SearchOrderingHint::Unordered
        );
        let top = ResolvedAbility::new(
            Effect::PutAtLibraryPosition {
                target: TargetFilter::ParentTarget,
                count: QuantityExpr::Fixed { value: 0 },
                position: LibraryPosition::Top,
                arranger: None,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        assert_eq!(
            search_ordering_hint(&state, &search.clone().sub_ability(top.clone()), 2),
            SearchOrderingHint::OrderedToLibraryTop
        );
        let nested = top.sub_ability(make_search_ability(TargetFilter::Any, 1));
        assert_eq!(
            search_ordering_hint(&state, &search.sub_ability(nested), 2),
            SearchOrderingHint::Unordered
        );
    }

    #[test]
    fn ordering_hint_preserves_tracked_set_shuffle_but_not_searched_library_shuffle() {
        let state = GameState::new_two_player(42);
        let top = ResolvedAbility::new(
            Effect::PutAtLibraryPosition {
                target: TargetFilter::ParentTarget,
                count: QuantityExpr::Fixed { value: 0 },
                position: LibraryPosition::Top,
                arranger: None,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        for (target, expected) in [
            (
                TargetFilter::TrackedSet {
                    id: crate::types::identifiers::TrackedSetId(0),
                },
                SearchOrderingHint::OrderedToLibraryTop,
            ),
            (TargetFilter::Controller, SearchOrderingHint::Unordered),
        ] {
            let shuffle = ResolvedAbility::new(
                Effect::Shuffle { target },
                vec![],
                ObjectId(100),
                PlayerId(0),
            );
            let search = make_search_ability(TargetFilter::Any, 2)
                .sub_ability(top.clone().sub_ability(shuffle));
            assert_eq!(search_ordering_hint(&state, &search, 2), expected);
        }
    }

    fn add_library_creature(
        state: &mut GameState,
        card_id: u64,
        owner: PlayerId,
        name: &str,
    ) -> ObjectId {
        let id = create_object(
            state,
            CardId(card_id),
            owner,
            name.to_string(),
            Zone::Library,
        );
        state
            .objects
            .get_mut(&id)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);
        id
    }

    fn add_library_land(
        state: &mut GameState,
        card_id: u64,
        owner: PlayerId,
        name: &str,
        basic: bool,
    ) -> ObjectId {
        let id = create_object(
            state,
            CardId(card_id),
            owner,
            name.to_string(),
            Zone::Library,
        );
        let obj = state.objects.get_mut(&id).unwrap();
        obj.card_types.core_types = vec![CoreType::Land];
        if basic {
            obj.card_types
                .supertypes
                .push(crate::types::card_type::Supertype::Basic);
        }
        id
    }

    fn add_library_land_with_subtype(
        state: &mut GameState,
        card_id: u64,
        owner: PlayerId,
        name: &str,
        subtype: &str,
    ) -> ObjectId {
        let id = add_library_land(state, card_id, owner, name, false);
        state
            .objects
            .get_mut(&id)
            .unwrap()
            .card_types
            .subtypes
            .push(subtype.to_string());
        id
    }

    fn make_multi_zone_named_search(name: &str, zones: Vec<Zone>) -> ResolvedAbility {
        ResolvedAbility::new(
            Effect::SearchLibrary {
                filter: TargetFilter::Typed(TypedFilter::default().properties(vec![
                    FilterProp::Named {
                        name: name.to_string(),
                    },
                ])),
                count: QuantityExpr::Fixed { value: 1 },
                reveal: false,
                target_player: None,
                selection_constraint: SearchSelectionConstraint::None,
                split: None,
                zone_selection: Default::default(),
                source_zones: zones,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        )
    }

    #[test]
    fn multi_zone_search_offers_cards_from_every_searched_zone() {
        // CR 701.23a: A God-Pharaoh's-Gift-class tutor searches graveyard + hand
        // + library; a matching card in any of those zones is a legal choice.
        let mut state = GameState::new_two_player(42);
        let gy = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Target".to_string(),
            Zone::Graveyard,
        );
        let hand = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Target".to_string(),
            Zone::Hand,
        );
        let lib = create_object(
            &mut state,
            CardId(3),
            PlayerId(0),
            "Target".to_string(),
            Zone::Library,
        );
        let _other = create_object(
            &mut state,
            CardId(4),
            PlayerId(0),
            "Other".to_string(),
            Zone::Graveyard,
        );

        let ability = make_multi_zone_named_search(
            "Target",
            vec![Zone::Graveyard, Zone::Hand, Zone::Library],
        );
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        // CR 701.23a: Library is among the searched zones, so SearchedLibrary fires.
        assert!(events.iter().any(|event| matches!(
            event,
            GameEvent::PlayerPerformedAction {
                action: PlayerActionKind::SearchedLibrary,
                ..
            }
        )));
        assert!(state
            .players_who_searched_library_this_turn
            .contains(&PlayerId(0)));

        match &state.waiting_for {
            WaitingFor::SearchChoice {
                cards,
                library_owner,
                ..
            } => {
                assert_eq!(*library_owner, Some(PlayerId(0)));
                assert!(cards.contains(&gy), "graveyard match should be offered");
                assert!(cards.contains(&hand), "hand match should be offered");
                assert!(cards.contains(&lib), "library match should be offered");
                assert_eq!(cards.len(), 3, "only the three 'Target' cards");
            }
            other => panic!("Expected SearchChoice, got {:?}", other),
        }
    }

    #[test]
    fn search_without_library_zone_does_not_mark_searched_library() {
        // CR 701.23a: A search restricted to non-library zones (or whose library
        // component is muzzled) must not set the "searched a library" flag.
        let mut state = GameState::new_two_player(42);
        let gy = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Target".to_string(),
            Zone::Graveyard,
        );

        let ability = make_multi_zone_named_search("Target", vec![Zone::Graveyard, Zone::Hand]);
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        assert!(!events.iter().any(|event| matches!(
            event,
            GameEvent::PlayerPerformedAction {
                action: PlayerActionKind::SearchedLibrary,
                ..
            }
        )));
        assert!(!state
            .players_who_searched_library_this_turn
            .contains(&PlayerId(0)));
        match &state.waiting_for {
            WaitingFor::SearchChoice {
                cards,
                library_owner,
                ..
            } => {
                assert_eq!(*library_owner, None);
                assert!(cards.contains(&gy));
            }
            other => panic!("Expected SearchChoice, got {:?}", other),
        }
    }

    #[test]
    fn muzzled_mixed_zone_search_drops_library_provenance() {
        let mut state = GameState::new_two_player(42);
        add_cant_search_library_permanent(
            &mut state,
            PlayerId(1),
            ProhibitionScope::Opponents,
            SearchProhibitionSubject::CauseController,
        );
        let gy = create_object(
            &mut state,
            CardId(10),
            PlayerId(0),
            "Target".to_string(),
            Zone::Graveyard,
        );
        let ability = make_multi_zone_named_search(
            "Target",
            vec![Zone::Graveyard, Zone::Hand, Zone::Library],
        );

        resolve(&mut state, &ability, &mut Vec::new()).unwrap();

        match &state.waiting_for {
            WaitingFor::SearchChoice {
                cards,
                library_owner,
                ..
            } => {
                assert_eq!(*library_owner, None);
                assert_eq!(cards, &vec![gy]);
            }
            other => panic!("Expected SearchChoice, got {other:?}"),
        }
    }

    #[test]
    fn search_finds_matching_cards_sets_search_choice() {
        let mut state = GameState::new_two_player(42);
        let bear = add_library_creature(&mut state, 1, PlayerId(0), "Bear");
        let _land = add_library_land(&mut state, 2, PlayerId(0), "Forest", true);

        let ability = make_search_ability(TargetFilter::Typed(TypedFilter::creature()), 1);
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        assert!(events.iter().any(|event| matches!(
            event,
            GameEvent::PlayerPerformedAction {
                player_id,
                action: PlayerActionKind::SearchedLibrary,
                ..
            } if *player_id == PlayerId(0)
        )));

        match &state.waiting_for {
            WaitingFor::SearchChoice {
                player,
                cards,
                count,
                reveal,
                ..
            } => {
                assert_eq!(*player, PlayerId(0));
                assert_eq!(*count, 1);
                assert!(!reveal);
                assert!(cards.contains(&bear), "Should contain the creature");
                assert_eq!(cards.len(), 1, "Should NOT contain the land");
            }
            other => panic!("Expected SearchChoice, got {:?}", other),
        }
    }

    #[test]
    fn stated_quality_library_search_can_fail_to_find_with_matches_present() {
        use crate::game::engine::apply;
        use crate::types::actions::GameAction;

        let mut state = GameState::new_two_player(42);
        let forest = add_library_land_with_subtype(&mut state, 1, PlayerId(0), "Forest", "Forest");
        let island = add_library_land_with_subtype(&mut state, 2, PlayerId(0), "Island", "Island");
        let swamp = add_library_land_with_subtype(&mut state, 3, PlayerId(0), "Swamp", "Swamp");
        let filter = TargetFilter::Or {
            filters: vec![
                TargetFilter::Typed(TypedFilter::land().subtype("Forest".to_string())),
                TargetFilter::Typed(TypedFilter::land().subtype("Island".to_string())),
            ],
        };
        let ability = make_search_ability(filter, 1);

        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        match &state.waiting_for {
            WaitingFor::SearchChoice {
                cards,
                count,
                up_to,
                allows_partial_find,
                constraint,
                ..
            } => {
                assert_eq!(*count, 1);
                assert!(!*up_to, "printed text is not an up-to search");
                assert!(
                    *allows_partial_find,
                    "hidden-zone stated-quality search permits fail-to-find"
                );
                assert!(cards.contains(&forest));
                assert!(cards.contains(&island));
                assert!(!cards.contains(&swamp));
                assert!(matches!(constraint, SearchSelectionConstraint::None));
            }
            other => panic!("Expected SearchChoice, got {:?}", other),
        }

        let result = apply(
            &mut state,
            PlayerId(0),
            GameAction::SelectCards { cards: vec![] },
        )
        .unwrap();

        assert!(matches!(result.waiting_for, WaitingFor::Priority { .. }));
        assert!(state.players[0].library.contains(&forest));
        assert!(state.players[0].library.contains(&island));
        assert!(state.players[0].library.contains(&swamp));
    }

    #[test]
    fn search_up_to_propagates_flag_and_floors_sentinel_to_matching_len() {
        // CR 107.1c: Sarkhan -7 pattern — "any number of Dragon creature cards".
        // Parser emits count=i32::MAX + up_to=true; resolver must floor pick_count
        // to matching.len() AND propagate up_to=true into SearchChoice.
        let mut state = GameState::new_two_player(42);
        let _c1 = add_library_creature(&mut state, 1, PlayerId(0), "Dragon A");
        let _c2 = add_library_creature(&mut state, 2, PlayerId(0), "Dragon B");

        let ability =
            make_search_ability_up_to(TargetFilter::Typed(TypedFilter::creature()), i32::MAX);
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        match &state.waiting_for {
            WaitingFor::SearchChoice {
                count,
                up_to,
                cards,
                ..
            } => {
                assert!(*up_to, "up_to should propagate into SearchChoice");
                assert_eq!(*count, 2, "pick_count should floor to matching.len()");
                assert_eq!(cards.len(), 2);
            }
            other => panic!("Expected SearchChoice, got {:?}", other),
        }
    }

    #[test]
    fn search_with_any_filter_shows_all_library_cards() {
        let mut state = GameState::new_two_player(42);
        let card1 = add_library_creature(&mut state, 1, PlayerId(0), "Bear");
        let card2 = add_library_land(&mut state, 2, PlayerId(0), "Forest", true);

        let ability = make_search_ability(TargetFilter::Any, 1);
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        match &state.waiting_for {
            WaitingFor::SearchChoice {
                cards, constraint, ..
            } => {
                assert_eq!(cards.len(), 2);
                assert!(cards.contains(&card1));
                assert!(cards.contains(&card2));
                assert!(matches!(constraint, SearchSelectionConstraint::None));
            }
            other => panic!("Expected SearchChoice, got {:?}", other),
        }
    }

    #[test]
    fn search_empty_library_resolves_immediately() {
        let mut state = GameState::new_two_player(42);
        assert!(state.players[0].library.is_empty());

        let ability = make_search_ability(TargetFilter::Any, 1);
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        // Should NOT set SearchChoice — fail to find
        assert!(
            !matches!(state.waiting_for, WaitingFor::SearchChoice { .. }),
            "Should not set SearchChoice for empty library"
        );
        assert!(events.iter().any(|event| matches!(
            event,
            GameEvent::PlayerPerformedAction {
                player_id,
                action: PlayerActionKind::SearchedLibrary,
                ..
            } if *player_id == PlayerId(0)
        )));
        assert!(events.iter().any(|e| matches!(
            e,
            GameEvent::EffectResolved {
                kind: EffectKind::SearchLibrary,
                ..
            }
        )));
    }

    #[test]
    fn search_no_matches_resolves_immediately() {
        let mut state = GameState::new_two_player(42);
        // Only lands in library, searching for creatures
        add_library_land(&mut state, 1, PlayerId(0), "Forest", true);
        add_library_land(&mut state, 2, PlayerId(0), "Plains", true);

        let ability = make_search_ability(TargetFilter::Typed(TypedFilter::creature()), 1);
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        assert!(
            !matches!(state.waiting_for, WaitingFor::SearchChoice { .. }),
            "Should not set SearchChoice when no cards match"
        );
    }

    /// CR 701.23b + CR 701.20a: End-to-end Ranging Raptors / Rampant Growth shape —
    /// SearchLibrary(basic land) → ChangeZone(Library→Battlefield, Any) → Shuffle.
    /// When the library contains no matching cards, the search fails to find,
    /// the put-step must no-op (via the change_zone Library+Any+empty-targets
    /// guard), and the trailing Shuffle MUST still fire. This locks down the
    /// full chain traversal that the change_zone unit test alone cannot verify.
    #[test]
    fn search_fail_to_find_preserves_shuffle_tail() {
        use crate::game::effects::resolve_ability_chain;
        use crate::types::ability::Effect;

        let mut state = GameState::new_two_player(42);
        // Library has only non-basic cards; the search for a basic land will
        // fail to find. Both players seeded so a regression that scans across
        // libraries would have candidates to pull.
        let p0_nonbasic = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Non-basic".to_string(),
            Zone::Library,
        );
        let p1_card = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Opponent Card".to_string(),
            Zone::Library,
        );
        let battlefield_before = state.battlefield.clone();

        // Chain: Search(basic land) → ChangeZone(Library→Battlefield, Any) → Shuffle.
        let shuffle_step = ResolvedAbility::new(
            Effect::Shuffle {
                target: TargetFilter::Controller,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        let put_step = ResolvedAbility::new(
            Effect::ChangeZone {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                origin: Some(Zone::Library),
                destination: Zone::Battlefield,
                target: TargetFilter::Any,
                owner_library: false,
                enter_transformed: false,
                enters_under: None,
                enter_tapped: crate::types::zones::EtbTapState::Tapped,
                enters_attacking: false,
                up_to: false,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                enters_modified_if: None,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        )
        .sub_ability(shuffle_step);
        let search_step = ResolvedAbility::new(
            Effect::SearchLibrary {
                filter: TargetFilter::Typed(TypedFilter::land().properties(vec![
                    crate::types::ability::FilterProp::HasSupertype {
                        value: crate::types::card_type::Supertype::Basic,
                    },
                ])),
                count: QuantityExpr::Fixed { value: 1 },
                reveal: false,
                target_player: None,
                selection_constraint: SearchSelectionConstraint::None,
                split: None,
                zone_selection: Default::default(),
                source_zones: vec![crate::types::zones::Zone::Library],
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        )
        .sub_ability(put_step);

        let mut events = Vec::new();
        resolve_ability_chain(&mut state, &search_step, &mut events, 0).unwrap();

        assert_eq!(
            state.battlefield, battlefield_before,
            "Fail-to-find must NOT move any library card onto the battlefield"
        );
        assert_eq!(
            state.objects[&p0_nonbasic].zone,
            Zone::Library,
            "Non-basic library card stays put on fail-to-find"
        );
        assert_eq!(
            state.objects[&p1_card].zone,
            Zone::Library,
            "Opponent library card must not be reachable from a fail-to-find put-step"
        );
        assert!(
            !matches!(state.waiting_for, WaitingFor::EffectZoneChoice { .. }),
            "Fail-to-find must not prompt an EffectZoneChoice (the reported bug)"
        );
        assert!(
            events.iter().any(|e| matches!(
                e,
                GameEvent::EffectResolved {
                    kind: EffectKind::Shuffle,
                    ..
                }
            )),
            "Trailing Shuffle MUST fire even when the search found nothing \
             (CR 701.20a: the 'then shuffle' tail is unconditional)"
        );
    }

    #[test]
    fn multizone_tutor_moves_graveyard_pick_to_battlefield() {
        // CR 701.23a: A God-Pharaoh's-Gift-class tutor finds the card in the
        // graveyard/hand/library; the put-step must move it from wherever it
        // was chosen. Regression guard for the origin=Library put-step bug.
        use crate::game::effects::resolve_ability_chain;
        use crate::game::engine::apply;
        use crate::types::ability::{Effect, FilterProp};
        use crate::types::actions::GameAction;

        let mut state = GameState::new_two_player(42);
        let gy = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Target".to_string(),
            Zone::Graveyard,
        );

        let shuffle_step = ResolvedAbility::new(
            Effect::Shuffle {
                target: TargetFilter::Controller,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        // Multi-zone put-step carries origin: None (move the card from its
        // actual zone), as the parser now emits for multi-zone tutors.
        let put_step = ResolvedAbility::new(
            Effect::ChangeZone {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                origin: None,
                destination: Zone::Battlefield,
                target: TargetFilter::Any,
                owner_library: false,
                enter_transformed: false,
                enters_under: None,
                enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                enters_attacking: false,
                up_to: false,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                enters_modified_if: None,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        )
        .sub_ability(shuffle_step);
        let search_step = ResolvedAbility::new(
            Effect::SearchLibrary {
                filter: TargetFilter::Typed(TypedFilter::default().properties(vec![
                    FilterProp::Named {
                        name: "Target".to_string(),
                    },
                ])),
                count: QuantityExpr::Fixed { value: 1 },
                reveal: true,
                target_player: None,
                selection_constraint: SearchSelectionConstraint::None,
                split: None,
                zone_selection: Default::default(),
                source_zones: vec![Zone::Graveyard, Zone::Hand, Zone::Library],
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        )
        .sub_ability(put_step);

        let mut events = Vec::new();
        resolve_ability_chain(&mut state, &search_step, &mut events, 0).unwrap();
        assert!(matches!(state.waiting_for, WaitingFor::SearchChoice { .. }));

        apply(
            &mut state,
            PlayerId(0),
            GameAction::SelectCards { cards: vec![gy] },
        )
        .unwrap();

        assert_eq!(
            state.objects[&gy].zone,
            Zone::Battlefield,
            "graveyard-chosen card must reach the battlefield"
        );
    }

    #[test]
    fn search_choice_change_zone_continuation_moves_selected_card_to_hand() {
        use crate::game::effects::resolve_ability_chain;
        use crate::game::engine::apply;
        use crate::types::ability::Effect;
        use crate::types::actions::GameAction;

        let mut state = GameState::new_two_player(42);
        let land = add_library_land(&mut state, 1, PlayerId(0), "Forest", true);

        let shuffle_step = ResolvedAbility::new(
            Effect::Shuffle {
                target: TargetFilter::Controller,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        let put_step = ResolvedAbility::new(
            Effect::ChangeZone {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                origin: Some(Zone::Library),
                destination: Zone::Hand,
                target: TargetFilter::Any,
                owner_library: false,
                enter_transformed: false,
                enters_under: None,
                enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                enters_attacking: false,
                up_to: false,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                enters_modified_if: None,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        )
        .sub_ability(shuffle_step);
        let search_step = ResolvedAbility::new(
            Effect::SearchLibrary {
                filter: TargetFilter::Typed(TypedFilter::land().properties(vec![
                    crate::types::ability::FilterProp::HasSupertype {
                        value: crate::types::card_type::Supertype::Basic,
                    },
                ])),
                count: QuantityExpr::Fixed { value: 1 },
                reveal: true,
                target_player: None,
                selection_constraint: SearchSelectionConstraint::None,
                split: None,
                zone_selection: Default::default(),
                source_zones: vec![crate::types::zones::Zone::Library],
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        )
        .sub_ability(put_step);

        let mut events = Vec::new();
        resolve_ability_chain(&mut state, &search_step, &mut events, 0).unwrap();
        assert!(matches!(state.waiting_for, WaitingFor::SearchChoice { .. }));

        apply(
            &mut state,
            PlayerId(0),
            GameAction::SelectCards { cards: vec![land] },
        )
        .unwrap();

        assert_eq!(state.objects[&land].zone, Zone::Hand);
        assert!(state.players[0].hand.contains(&land));
    }

    #[test]
    fn search_fail_to_find_no_ops_top_of_library_put() {
        // CR 701.23b: A top-of-library tutor (Search -> Shuffle ->
        // PutAtLibraryPosition, e.g. Mystical/Vampiric/Worldly Tutor) that finds
        // nothing must shuffle and place no card — not error. The search returns
        // early without a SearchChoice, so the `PutAtLibraryPosition { target: Any }`
        // resolves with no forwarded card and must no-op rather than raise
        // "requires a target".
        use crate::game::effects::resolve_ability_chain;
        use crate::types::ability::{Effect, LibraryPosition, TypeFilter};

        let mut state = GameState::new_two_player(42);
        // Library holds only a Forest; the search wants an Island -> fail to find.
        let forest = add_library_land_with_subtype(&mut state, 1, PlayerId(0), "Forest", "Forest");

        let put_step = ResolvedAbility::new(
            Effect::PutAtLibraryPosition {
                target: TargetFilter::Any,
                count: QuantityExpr::Fixed { value: 1 },
                position: LibraryPosition::Top,
                arranger: None,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        let shuffle_step = ResolvedAbility::new(
            Effect::Shuffle {
                target: TargetFilter::Controller,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        )
        .sub_ability(put_step);
        let search_step = ResolvedAbility::new(
            Effect::SearchLibrary {
                filter: TargetFilter::Typed(
                    TypedFilter::land().with_type(TypeFilter::Subtype("Island".to_string())),
                ),
                count: QuantityExpr::Fixed { value: 1 },
                reveal: true,
                target_player: None,
                selection_constraint: SearchSelectionConstraint::None,
                split: None,
                zone_selection: Default::default(),
                source_zones: vec![Zone::Library],
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        )
        .sub_ability(shuffle_step);

        let mut events = Vec::new();
        let result = resolve_ability_chain(&mut state, &search_step, &mut events, 0);
        assert!(
            result.is_ok(),
            "fail-to-find tutor must no-op PutAtLibraryPosition, got {result:?}"
        );
        // No card was found, so no choice is pending and the Forest stays put.
        assert!(!matches!(
            state.waiting_for,
            WaitingFor::SearchChoice { .. }
        ));
        assert_eq!(state.objects[&forest].zone, Zone::Library);
    }

    #[test]
    fn beseech_unbargained_search_exiles_then_moves_uncast_card_to_hand() {
        use crate::game::ability_utils::build_resolved_from_def;
        use crate::game::effects::resolve_ability_chain;
        use crate::game::engine::apply;
        use crate::parser::oracle_effect::parse_effect_chain;
        use crate::types::ability::AbilityKind;
        use crate::types::actions::GameAction;

        let mut state = GameState::new_two_player(42);
        let found = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Found Spell".to_string(),
            Zone::Library,
        );
        state
            .objects
            .get_mut(&found)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Sorcery);
        let ability = parse_effect_chain(
            "search your library for a card, exile it face down, then shuffle. if this spell was bargained, you may cast the exiled card without paying its mana cost if that spell's mana value is 4 or less. put the exiled card into your hand if it wasn't cast this way",
            AbilityKind::Spell,
        );
        let resolved = build_resolved_from_def(&ability, ObjectId(100), PlayerId(0));
        assert!(
            resolved
                .sub_ability
                .as_ref()
                .is_some_and(|sub| sub.context.face_down_in_exile.is_face_down()),
            "the resolved exile continuation must retain typed concealment"
        );

        let mut events = Vec::new();
        resolve_ability_chain(&mut state, &resolved, &mut events, 0).unwrap();
        assert!(matches!(state.waiting_for, WaitingFor::SearchChoice { .. }));

        let selection_result = apply(
            &mut state,
            PlayerId(0),
            GameAction::SelectCards { cards: vec![found] },
        )
        .unwrap();
        events.extend(selection_result.events);

        assert!(
            !matches!(state.waiting_for, WaitingFor::OptionalEffectChoice { .. }),
            "unbargained Beseech must not offer the cast choice"
        );
        assert_eq!(state.objects[&found].zone, Zone::Hand);
        assert!(state.players[0].hand.contains(&found));

        let concealed_exile = events.iter().find_map(|event| match event {
            GameEvent::ZoneChanged {
                object_id,
                from: Some(Zone::Library),
                to: Zone::Exile,
                record,
            } if *object_id == found => Some(record),
            _ => None,
        });
        assert!(
            concealed_exile.is_some_and(|record| record
                .trigger_source_context
                .as_ref()
                .is_some_and(|context| context.face_down)),
            "Beseech's library-to-exile record must retain event-time concealment"
        );
        assert!(state
            .zone_changes_this_turn
            .iter()
            .rev()
            .find(|record| record.object_id == found && record.to_zone == Zone::Exile)
            .and_then(|record| record.trigger_source_context.as_ref())
            .is_some_and(|context| context.face_down));
        let owner_events =
            crate::game::visibility::filter_events_for_viewer(&events, &state, PlayerId(0));
        let opponent_events =
            crate::game::visibility::filter_events_for_viewer(&events, &state, PlayerId(1));
        assert!(owner_events.iter().any(|event| matches!(
            event,
            GameEvent::ZoneChanged {
                object_id,
                from: Some(Zone::Library),
                to: Zone::Exile,
                record,
            } if *object_id == found
                && record
                    .trigger_source_context
                    .as_ref()
                    .is_some_and(|context| context.face_down)
        )));
        assert!(!opponent_events.iter().any(|event| matches!(
            event,
            GameEvent::ZoneChanged {
                object_id,
                from: Some(Zone::Library),
                to: Zone::Exile,
                ..
            } if *object_id == found
        )));
    }

    /// CR 701.23a + CR 406.3: a caster searching an opponent's library is the
    /// only player who learns the selected card when the continuation exiles it
    /// face down. The library owner and a third-party spectator must receive
    /// neither the hidden-search witness nor the identity-bearing zone record.
    #[test]
    fn cross_owner_search_library_face_down_exile_is_visible_only_to_searcher() {
        use crate::game::effects::resolve_ability_chain;
        use crate::game::engine::apply;
        use crate::types::ability::{AbilityKind, ControllerRef, Effect};
        use crate::types::actions::GameAction;
        use crate::types::format::FormatConfig;

        let mut state = GameState::new(FormatConfig::standard(), 3, 42);
        let found = create_object(
            &mut state,
            CardId(104),
            PlayerId(1),
            "Opponent Hidden Creature".to_string(),
            Zone::Library,
        );
        state.objects.get_mut(&found).unwrap().card_types.core_types = vec![CoreType::Creature];

        let mut exile_step = ResolvedAbility::new(
            Effect::ChangeZone {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                origin: Some(Zone::Library),
                destination: Zone::Exile,
                target: TargetFilter::Any,
                owner_library: false,
                enter_transformed: false,
                enters_under: None,
                enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                enters_attacking: false,
                up_to: false,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                enters_modified_if: None,
            },
            vec![],
            ObjectId(105),
            PlayerId(0),
        );
        exile_step.context.face_down_in_exile = crate::types::ability::ExileConcealment::FaceDown;
        let search = ResolvedAbility::new(
            Effect::SearchLibrary {
                filter: TargetFilter::Any,
                count: QuantityExpr::Fixed { value: 1 },
                reveal: false,
                target_player: Some(TargetFilter::Typed(
                    TypedFilter::default().controller(ControllerRef::Opponent),
                )),
                selection_constraint: SearchSelectionConstraint::None,
                split: None,
                zone_selection: Default::default(),
                source_zones: vec![Zone::Library],
            },
            vec![TargetRef::Player(PlayerId(1))],
            ObjectId(105),
            PlayerId(0),
        )
        .kind(AbilityKind::Spell)
        .sub_ability(exile_step);

        let mut events = Vec::new();
        resolve_ability_chain(&mut state, &search, &mut events, 0).unwrap();
        assert!(matches!(
            state.waiting_for,
            WaitingFor::SearchChoice {
                player: PlayerId(0),
                ref cards,
                ..
            } if cards.as_slice() == [found]
        ));

        let selection = apply(
            &mut state,
            PlayerId(0),
            GameAction::SelectCards { cards: vec![found] },
        )
        .unwrap();
        events.extend(selection.events);

        assert_eq!(state.objects[&found].zone, Zone::Exile);
        assert!(state.objects[&found].face_down);
        assert!(events.iter().any(|event| matches!(
            event,
            GameEvent::HiddenSearchViewed {
                searcher: PlayerId(0),
                audience,
                ..
            } if audience == &[PlayerId(0)]
        )));
        assert!(events.iter().any(|event| matches!(
            event,
            GameEvent::ZoneChanged {
                object_id,
                from: Some(Zone::Library),
                to: Zone::Exile,
                record,
            } if *object_id == found
                && record
                    .trigger_source_context
                    .as_ref()
                    .is_some_and(|context| context.face_down)
        )));

        let searcher_view =
            crate::game::visibility::filter_events_for_viewer(&events, &state, PlayerId(0));
        let owner_view =
            crate::game::visibility::filter_events_for_viewer(&events, &state, PlayerId(1));
        let spectator_view =
            crate::game::visibility::filter_events_for_viewer(&events, &state, PlayerId(2));
        assert!(searcher_view
            .iter()
            .any(|event| matches!(event, GameEvent::HiddenSearchViewed { .. })));
        assert!(searcher_view.iter().any(|event| matches!(
            event,
            GameEvent::ZoneChanged {
                object_id,
                from: Some(Zone::Library),
                to: Zone::Exile,
                ..
            } if *object_id == found
        )));
        for view in [&owner_view, &spectator_view] {
            assert!(!view
                .iter()
                .any(|event| matches!(event, GameEvent::HiddenSearchViewed { .. })));
            assert!(!view.iter().any(|event| matches!(
                event,
                GameEvent::ZoneChanged {
                    object_id,
                    from: Some(Zone::Library),
                    to: Zone::Exile,
                    ..
                } if *object_id == found
            )));
        }
    }

    /// CR 701.23a + CR 406.3: the search-result continuation keeps its
    /// face-down exile intent when the selected card comes from a non-library
    /// source zone. The searcher may identify the card; other viewers must not.
    #[test]
    fn multizone_search_face_down_exile_is_visible_only_to_searcher() {
        use crate::game::ability_utils::build_resolved_from_def;
        use crate::game::effects::resolve_ability_chain;
        use crate::game::engine::apply;
        use crate::parser::oracle_effect::parse_effect_chain;
        use crate::types::ability::AbilityKind;
        use crate::types::actions::GameAction;
        use crate::types::format::FormatConfig;

        let mut state = GameState::new(FormatConfig::standard(), 3, 42);
        let found = create_object(
            &mut state,
            CardId(106),
            PlayerId(0),
            "Hidden Hand Card".to_string(),
            Zone::Hand,
        );
        let ability = parse_effect_chain(
            "search your graveyard, hand, and/or library for a card, then exile it face down",
            AbilityKind::Spell,
        );
        let resolved = build_resolved_from_def(&ability, ObjectId(107), PlayerId(0));

        let mut events = Vec::new();
        resolve_ability_chain(&mut state, &resolved, &mut events, 0).unwrap();
        // CR 608.2d: "and/or" asks for the zones first; branch 0 is every listed zone.
        let zones = apply(
            &mut state,
            PlayerId(0),
            GameAction::ChooseBranch { index: 0 },
        )
        .unwrap();
        events.extend(zones.events);
        assert!(matches!(
            state.waiting_for,
            WaitingFor::SearchChoice {
                player: PlayerId(0),
                ref cards,
                ..
            } if cards.as_slice() == [found]
        ));

        let selection = apply(
            &mut state,
            PlayerId(0),
            GameAction::SelectCards { cards: vec![found] },
        )
        .unwrap();
        events.extend(selection.events);

        assert_eq!(state.objects[&found].zone, Zone::Exile);
        assert!(state.objects[&found].face_down);

        let searcher_view =
            crate::game::visibility::filter_events_for_viewer(&events, &state, PlayerId(0));
        let opponent_view =
            crate::game::visibility::filter_events_for_viewer(&events, &state, PlayerId(1));
        assert!(searcher_view.iter().any(|event| matches!(
            event,
            GameEvent::HiddenSearchViewed {
                searcher: PlayerId(0),
                audience,
                ..
            } if audience == &[PlayerId(0)]
        )));
        let opponent_state = crate::game::visibility::filter_state_for_viewer(&state, PlayerId(1));
        assert_ne!(opponent_state.objects[&found].name, "Hidden Hand Card");
        assert!(searcher_view.iter().any(|event| matches!(
            event,
            GameEvent::HiddenSearchViewed { cards, .. }
                if cards.iter().any(|card| card.current_face.name == "Hidden Hand Card")
        )));
        assert!(!opponent_view
            .iter()
            .any(|event| matches!(event, GameEvent::HiddenSearchViewed { .. })));
        assert!(!opponent_view.iter().any(|event| matches!(
            event,
            GameEvent::ZoneChanged {
                object_id,
                from: Some(Zone::Hand),
                to: Zone::Exile,
                ..
            } if *object_id == found
        )));
    }

    /// CR 608.2g: accepting casts the exiled card while Beseech resolves, so the
    /// "if it wasn't cast this way" hand fallback does not run.
    #[test]
    fn beseech_bargained_accept_casts_during_resolution_without_hand_fallback() {
        use crate::game::ability_utils::build_resolved_from_def;
        use crate::game::effects::resolve_ability_chain;
        use crate::game::engine::apply;
        use crate::parser::oracle_effect::parse_effect_chain;
        use crate::types::ability::AbilityKind;
        use crate::types::actions::GameAction;

        let mut state = GameState::new_two_player(42);
        let found = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Found Spell".to_string(),
            Zone::Library,
        );
        {
            let obj = state.objects.get_mut(&found).unwrap();
            obj.card_types.core_types.push(CoreType::Sorcery);
            obj.mana_cost = ManaCost::generic(4);
        }
        let ability = parse_effect_chain(
            "search your library for a card, exile it face down, then shuffle. if this spell was bargained, you may cast the exiled card without paying its mana cost if that spell's mana value is 4 or less. put the exiled card into your hand if it wasn't cast this way",
            AbilityKind::Spell,
        );
        let mut resolved = build_resolved_from_def(&ability, ObjectId(100), PlayerId(0));
        resolved.context.additional_cost_paid = true;

        let mut events = Vec::new();
        resolve_ability_chain(&mut state, &resolved, &mut events, 0).unwrap();
        assert!(matches!(state.waiting_for, WaitingFor::SearchChoice { .. }));

        apply(
            &mut state,
            PlayerId(0),
            GameAction::SelectCards { cards: vec![found] },
        )
        .unwrap();
        assert!(matches!(
            state.waiting_for,
            WaitingFor::OptionalEffectChoice { .. }
        ));

        apply(
            &mut state,
            PlayerId(0),
            GameAction::DecideOptionalEffect { accept: true },
        )
        .unwrap();

        let obj = state.objects.get(&found).unwrap();
        assert_eq!(
            obj.zone,
            Zone::Stack,
            "the found spell is cast during resolution"
        );
        assert!(!state.players[0].hand.contains(&found));
        assert!(
            obj.casting_permissions.is_empty(),
            "no standing permission is left behind"
        );
    }

    #[test]
    fn sequential_searches_forward_each_selection_and_run_shuffle_tail() {
        use crate::game::effects::resolve_ability_chain;
        use crate::game::engine::apply;
        use crate::types::ability::{Effect, TypeFilter};
        use crate::types::actions::GameAction;

        let mut state = GameState::new_two_player(42);
        let forest = add_library_land_with_subtype(&mut state, 1, PlayerId(0), "Forest", "Forest");
        let plains = add_library_land_with_subtype(&mut state, 2, PlayerId(0), "Plains", "Plains");

        let shuffle_step = ResolvedAbility::new(
            Effect::Shuffle {
                target: TargetFilter::Controller,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        let put_plains_step = ResolvedAbility::new(
            Effect::ChangeZone {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                origin: Some(Zone::Library),
                destination: Zone::Battlefield,
                target: TargetFilter::Any,
                owner_library: false,
                enter_transformed: false,
                enters_under: None,
                enter_tapped: crate::types::zones::EtbTapState::Tapped,
                enters_attacking: false,
                up_to: false,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                enters_modified_if: None,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        )
        .sub_ability(shuffle_step);
        let search_plains_step = ResolvedAbility::new(
            Effect::SearchLibrary {
                filter: TargetFilter::Typed(
                    TypedFilter::land().with_type(TypeFilter::Subtype("Plains".to_string())),
                ),
                count: QuantityExpr::Fixed { value: 1 },
                reveal: false,
                target_player: None,
                selection_constraint: SearchSelectionConstraint::None,
                split: None,
                zone_selection: Default::default(),
                source_zones: vec![crate::types::zones::Zone::Library],
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        )
        .sub_ability(put_plains_step);
        let put_forest_step = ResolvedAbility::new(
            Effect::ChangeZone {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                origin: Some(Zone::Library),
                destination: Zone::Battlefield,
                target: TargetFilter::Any,
                owner_library: false,
                enter_transformed: false,
                enters_under: None,
                enter_tapped: crate::types::zones::EtbTapState::Tapped,
                enters_attacking: false,
                up_to: false,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                enters_modified_if: None,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        )
        .sub_ability(search_plains_step);
        let search_forest_step = ResolvedAbility::new(
            Effect::SearchLibrary {
                filter: TargetFilter::Typed(
                    TypedFilter::land().with_type(TypeFilter::Subtype("Forest".to_string())),
                ),
                count: QuantityExpr::Fixed { value: 1 },
                reveal: false,
                target_player: None,
                selection_constraint: SearchSelectionConstraint::None,
                split: None,
                zone_selection: Default::default(),
                source_zones: vec![crate::types::zones::Zone::Library],
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        )
        .sub_ability(put_forest_step);

        let mut all_events = Vec::new();
        resolve_ability_chain(&mut state, &search_forest_step, &mut all_events, 0).unwrap();

        match &state.waiting_for {
            WaitingFor::SearchChoice { cards, .. } => {
                assert_eq!(cards, &vec![forest], "first search should offer Forest");
            }
            other => panic!("expected first SearchChoice, got {:?}", other),
        }

        let result = apply(
            &mut state,
            PlayerId(0),
            GameAction::SelectCards {
                cards: vec![forest],
            },
        )
        .unwrap();
        all_events.extend(result.events);

        assert_eq!(state.objects[&forest].zone, Zone::Battlefield);
        assert!(state.objects[&forest].tapped);
        assert_eq!(
            state.objects[&plains].zone,
            Zone::Library,
            "Plains should wait for the second search selection"
        );

        match &state.waiting_for {
            WaitingFor::SearchChoice { cards, .. } => {
                assert_eq!(cards, &vec![plains], "second search should offer Plains");
            }
            other => panic!("expected second SearchChoice, got {:?}", other),
        }
        assert!(
            state.active_library_searches.get(&PlayerId(0)).is_some(),
            "the first search must settle before the second session becomes active"
        );

        let result = apply(
            &mut state,
            PlayerId(0),
            GameAction::SelectCards {
                cards: vec![plains],
            },
        )
        .unwrap();
        all_events.extend(result.events);

        assert_eq!(state.objects[&plains].zone, Zone::Battlefield);
        assert!(state.objects[&plains].tapped);
        assert!(state.active_ability_continuation().is_none());
        assert!(state.active_repeat_for().is_none());
        assert!(state.active_library_searches.is_empty());
        assert!(state.active_search_decision_controls.is_empty());
        assert!(all_events.iter().any(|event| matches!(
            event,
            GameEvent::EffectResolved {
                kind: EffectKind::Shuffle,
                ..
            }
        )));
    }

    #[test]
    fn search_only_searches_controllers_library() {
        let mut state = GameState::new_two_player(42);
        let _opponent_creature = add_library_creature(&mut state, 1, PlayerId(1), "Opponent Bear");
        // Controller has no creatures
        add_library_land(&mut state, 2, PlayerId(0), "Forest", true);

        let ability = make_search_ability(TargetFilter::Typed(TypedFilter::creature()), 1);
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        // Should fail to find — opponent's library is not searched
        assert!(
            !matches!(state.waiting_for, WaitingFor::SearchChoice { .. }),
            "Should not search opponent's library"
        );
    }

    #[test]
    fn search_with_reveal_sets_reveal_flag() {
        let mut state = GameState::new_two_player(42);
        add_library_creature(&mut state, 1, PlayerId(0), "Bear");

        let ability = ResolvedAbility::new(
            Effect::SearchLibrary {
                filter: TargetFilter::Typed(TypedFilter::creature()),
                count: QuantityExpr::Fixed { value: 1 },
                reveal: true,
                target_player: None,
                selection_constraint: SearchSelectionConstraint::None,
                split: None,
                zone_selection: Default::default(),
                source_zones: vec![crate::types::zones::Zone::Library],
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        match &state.waiting_for {
            WaitingFor::SearchChoice { reveal, .. } => {
                assert!(*reveal);
            }
            other => panic!("Expected SearchChoice, got {:?}", other),
        }
    }

    fn add_library_creature_with_cmc(
        state: &mut GameState,
        card_id: u64,
        owner: PlayerId,
        name: &str,
        cmc: u32,
    ) -> ObjectId {
        use crate::types::mana::ManaCost;
        let id = create_object(
            state,
            CardId(card_id),
            owner,
            name.to_string(),
            Zone::Library,
        );
        let obj = state.objects.get_mut(&id).unwrap();
        obj.card_types.core_types.push(CoreType::Creature);
        obj.mana_cost = ManaCost::generic(cmc);
        id
    }

    #[test]
    fn total_mana_value_selection_constraint_checks_chosen_set_sum() {
        let mut state = GameState::new_two_player(42);
        let cmc2 = add_library_creature_with_cmc(&mut state, 1, PlayerId(0), "Small", 2);
        let cmc4 = add_library_creature_with_cmc(&mut state, 2, PlayerId(0), "Mid", 4);
        let cmc5 = add_library_creature_with_cmc(&mut state, 3, PlayerId(0), "Large", 5);
        let constraint = SearchSelectionConstraint::TotalManaValue {
            comparator: Comparator::LE,
            value: 6,
        };

        assert!(selection_satisfies_constraint(
            &state,
            &[cmc2, cmc4],
            &constraint
        ));
        assert!(!selection_satisfies_constraint(
            &state,
            &[cmc2, cmc5],
            &constraint
        ));
    }

    #[test]
    fn distinct_quality_selection_constraint_checks_power() {
        let mut state = GameState::new_two_player(42);
        let bear = add_library_creature(&mut state, 1, PlayerId(0), "Bear");
        let hound = add_library_creature(&mut state, 2, PlayerId(0), "Hound");
        let drake = add_library_creature(&mut state, 3, PlayerId(0), "Drake");
        state.objects.get_mut(&bear).unwrap().set_power(Some(2));
        state.objects.get_mut(&hound).unwrap().set_power(Some(2));
        state.objects.get_mut(&drake).unwrap().set_power(Some(3));
        let constraint = SearchSelectionConstraint::SharesQualities {
            qualities: vec![SharedQuality::Power],
            relation: SharedQualityRelation::DoesNotShare,
        };

        assert!(selection_satisfies_constraint(
            &state,
            &[bear, drake],
            &constraint
        ));
        assert!(!selection_satisfies_constraint(
            &state,
            &[bear, hound],
            &constraint
        ));
    }

    #[test]
    fn distinct_quality_selection_constraint_checks_multiple_qualities() {
        let mut state = GameState::new_two_player(42);
        let artifact_creature = add_library_creature(&mut state, 1, PlayerId(0), "Construct");
        let sorcery = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Spell".to_string(),
            Zone::Library,
        );
        {
            let obj = state.objects.get_mut(&artifact_creature).unwrap();
            obj.set_power(Some(2));
            obj.set_toughness(Some(2));
            obj.mana_cost = crate::types::mana::ManaCost::generic(2);
            obj.card_types.core_types.push(CoreType::Artifact);
        }
        {
            let obj = state.objects.get_mut(&sorcery).unwrap();
            obj.set_power(Some(3));
            obj.set_toughness(Some(3));
            obj.mana_cost = crate::types::mana::ManaCost::generic(3);
            obj.card_types.core_types = vec![CoreType::Sorcery];
        }
        let constraint = SearchSelectionConstraint::SharesQualities {
            qualities: vec![
                SharedQuality::ManaValue,
                SharedQuality::Power,
                SharedQuality::Toughness,
                SharedQuality::CardType,
            ],
            relation: SharedQualityRelation::DoesNotShare,
        };

        assert!(selection_satisfies_constraint(
            &state,
            &[artifact_creature, sorcery],
            &constraint
        ));

        state.objects.get_mut(&sorcery).unwrap().set_power(Some(2));
        assert!(!selection_satisfies_constraint(
            &state,
            &[artifact_creature, sorcery],
            &constraint
        ));
    }

    #[test]
    fn distinct_quality_selection_constraint_allows_missing_power_toughness() {
        let mut state = GameState::new_two_player(42);
        let creature = add_library_creature(&mut state, 1, PlayerId(0), "Construct");
        let instant = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Spell".to_string(),
            Zone::Library,
        );
        {
            let obj = state.objects.get_mut(&creature).unwrap();
            obj.set_power(Some(2));
            obj.set_toughness(Some(2));
            obj.card_types.core_types.push(CoreType::Artifact);
        }
        state
            .objects
            .get_mut(&instant)
            .unwrap()
            .card_types
            .core_types = vec![CoreType::Instant];
        let constraint = SearchSelectionConstraint::SharesQualities {
            qualities: vec![
                SharedQuality::Power,
                SharedQuality::Toughness,
                SharedQuality::CardType,
            ],
            relation: SharedQualityRelation::DoesNotShare,
        };

        assert!(selection_satisfies_constraint(
            &state,
            &[creature, instant],
            &constraint
        ));
    }

    /// Library land card named `name` carrying the given land subtypes.
    fn add_typed_library_land(
        state: &mut GameState,
        card_id: u64,
        name: &str,
        subtypes: &[&str],
    ) -> ObjectId {
        let id = create_object(
            state,
            CardId(card_id),
            PlayerId(0),
            name.to_string(),
            Zone::Library,
        );
        let obj = state.objects.get_mut(&id).unwrap();
        obj.card_types.core_types.push(CoreType::Land);
        obj.card_types.subtypes = subtypes.iter().map(|s| s.to_string()).collect();
        id
    }

    /// CR 608.2d + CR 701.23a + CR 205.3i: `Shares` requires one value common to
    /// the WHOLE chosen set; `DoesNotShare` (the control) is pairwise distinct.
    #[test]
    fn shares_qualities_requires_a_value_common_to_every_chosen_card() {
        let mut state = GameState::new_two_player(42);
        let forest_a = add_typed_library_land(&mut state, 1, "Forest", &["Forest"]);
        let forest_b = add_typed_library_land(&mut state, 2, "Forest", &["Forest"]);
        let island = add_typed_library_land(&mut state, 3, "Island", &["Island"]);
        let forest_island =
            add_typed_library_land(&mut state, 4, "Forest Island", &["Forest", "Island"]);
        let island_swamp =
            add_typed_library_land(&mut state, 5, "Island Swamp", &["Island", "Swamp"]);
        let swamp_forest =
            add_typed_library_land(&mut state, 6, "Swamp Forest", &["Swamp", "Forest"]);
        let shares = |qualities: Vec<SharedQuality>| SearchSelectionConstraint::SharesQualities {
            qualities,
            relation: SharedQualityRelation::Shares,
        };
        let does_not_share =
            |qualities: Vec<SharedQuality>| SearchSelectionConstraint::SharesQualities {
                qualities,
                relation: SharedQualityRelation::DoesNotShare,
            };
        let land_type = shares(vec![SharedQuality::LandType]);

        // Positive reach guards: a shared land type is accepted.
        assert!(selection_satisfies_constraint(
            &state,
            &[forest_a, forest_b],
            &land_type
        ));
        assert!(selection_satisfies_constraint(
            &state,
            &[forest_island, island],
            &land_type
        ));
        // No land type in common.
        assert!(!selection_satisfies_constraint(
            &state,
            &[forest_a, island],
            &land_type
        ));
        // Pairwise overlap is not enough: each pair of the three cards shares a
        // land type, but no land type is common to all three.
        assert!(selection_satisfies_constraint(
            &state,
            &[forest_island, island_swamp],
            &land_type
        ));
        assert!(!selection_satisfies_constraint(
            &state,
            &[forest_island, island_swamp, swamp_forest],
            &land_type
        ));
        // Below two cards the restriction is vacuous (CR 701.23b partial find).
        assert!(selection_satisfies_constraint(&state, &[], &land_type));
        assert!(selection_satisfies_constraint(
            &state,
            &[island],
            &land_type
        ));
        // With two or more ids, a missing object fails the group.
        assert!(!selection_satisfies_constraint(
            &state,
            &[forest_a, ObjectId(9_999)],
            &land_type
        ));

        // `DoesNotShare` control on the same objects gives the opposite answer
        // where the two readings differ.
        let distinct_land_type = does_not_share(vec![SharedQuality::LandType]);
        assert!(selection_satisfies_constraint(
            &state,
            &[forest_a, island],
            &distinct_land_type
        ));
        assert!(!selection_satisfies_constraint(
            &state,
            &[forest_a, forest_b],
            &distinct_land_type
        ));

        // Two qualities: every listed quality needs its own common value.
        let land_type_and_name = shares(vec![SharedQuality::LandType, SharedQuality::Name]);
        assert!(selection_satisfies_constraint(
            &state,
            &[forest_a, forest_b],
            &land_type_and_name
        ));
        assert!(!selection_satisfies_constraint(
            &state,
            &[forest_island, island_swamp],
            &land_type_and_name
        ));
    }

    #[test]
    fn match_each_filter_selection_constraint_requires_distinct_assignments() {
        let mut state = GameState::new_two_player(42);
        let black_green = add_library_creature(&mut state, 1, PlayerId(0), "Golgari");
        let blue = add_library_creature(&mut state, 2, PlayerId(0), "Drake");
        let colorless = add_library_creature(&mut state, 3, PlayerId(0), "Construct");
        {
            let obj = state.objects.get_mut(&black_green).unwrap();
            obj.color = vec![
                crate::types::mana::ManaColor::Black,
                crate::types::mana::ManaColor::Green,
            ];
        }
        state.objects.get_mut(&blue).unwrap().color = vec![crate::types::mana::ManaColor::Blue];

        let color_filter = |color| {
            TargetFilter::Typed(TypedFilter {
                type_filters: vec![],
                controller: None,
                properties: vec![FilterProp::HasColor { color }],
            })
        };
        let constraint = SearchSelectionConstraint::MatchEachFilter {
            filters: vec![
                color_filter(crate::types::mana::ManaColor::Black),
                color_filter(crate::types::mana::ManaColor::Green),
                color_filter(crate::types::mana::ManaColor::Blue),
            ],
        };

        assert!(!selection_satisfies_constraint(
            &state,
            &[black_green, blue, colorless],
            &constraint
        ));

        let green = add_library_creature(&mut state, 4, PlayerId(0), "Elf");
        state.objects.get_mut(&green).unwrap().color = vec![crate::types::mana::ManaColor::Green];
        assert!(selection_satisfies_constraint(
            &state,
            &[black_green, green, blue],
            &constraint
        ));
    }

    /// CR 701.23b: a stated-quality MatchEachFilter search may find FEWER cards
    /// than there are filter slots — including none — when the library can't
    /// supply one card per slot (Aang's Journey kicked: basic land + Shrine, but
    /// the deck has no Shrine). Exercises the building-block legality authority
    /// across the full short/over/distinct-slot range, including the overlapping-
    /// filter backtracking case a greedy matcher silently breaks.
    #[test]
    fn match_each_filter_permits_partial_and_empty_fail_to_find() {
        let mut state = GameState::new_two_player(42);

        // A basic land and a Shrine enchantment in the library.
        let basic = add_library_land(&mut state, 1, PlayerId(0), "Forest", true);
        let shrine = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Honden".to_string(),
            Zone::Library,
        );
        {
            let obj = state.objects.get_mut(&shrine).unwrap();
            obj.card_types.core_types = vec![CoreType::Enchantment];
            obj.card_types.subtypes.push("Shrine".to_string());
        }

        let basic_filter = TargetFilter::Typed(TypedFilter {
            type_filters: vec![TypeFilter::Land],
            controller: None,
            properties: vec![FilterProp::HasSupertype {
                value: crate::types::card_type::Supertype::Basic,
            }],
        });
        let shrine_filter = TargetFilter::Typed(TypedFilter {
            type_filters: vec![TypeFilter::Subtype("Shrine".to_string())],
            controller: None,
            properties: vec![],
        });
        let constraint = SearchSelectionConstraint::MatchEachFilter {
            filters: vec![basic_filter.clone(), shrine_filter.clone()],
        };

        // Empty selection: always legal (full fail-to-find).
        assert!(selection_satisfies_constraint(&state, &[], &constraint));

        // Partial: a single basic fills the distinct basic slot, Shrine slot
        // left unfilled — legal.
        assert!(selection_satisfies_constraint(
            &state,
            &[basic],
            &constraint
        ));
        // A single Shrine fills the Shrine slot — legal.
        assert!(selection_satisfies_constraint(
            &state,
            &[shrine],
            &constraint
        ));

        // Full selection still legal.
        assert!(selection_satisfies_constraint(
            &state,
            &[basic, shrine],
            &constraint
        ));

        // A card matching NO slot is illegal even as a singleton: a vanilla
        // creature satisfies neither the basic-land nor the Shrine filter.
        let creature = add_library_creature(&mut state, 3, PlayerId(0), "Bear");
        assert!(!selection_satisfies_constraint(
            &state,
            &[creature],
            &constraint
        ));

        // Over-selection: more cards than filter slots is illegal.
        let basic2 = add_library_land(&mut state, 4, PlayerId(0), "Island", true);
        assert!(!selection_satisfies_constraint(
            &state,
            &[basic, shrine, basic2],
            &constraint
        ));

        // Two cards both matching only the same single slot is illegal: two
        // basics against [basic, Shrine] cannot both claim the lone basic slot.
        assert!(!selection_satisfies_constraint(
            &state,
            &[basic, basic2],
            &constraint
        ));
    }

    /// CR 701.23b: the card-anchored matcher MUST backtrack, not greedily bind
    /// the first matching slot. For overlapping filters `[basic-or-Shrine, Shrine]`
    /// and chosen `[shrine, basic]`, a greedy matcher binds shrine→slot0 then
    /// fails basic→slot1 (Shrine-only), falsely rejecting the legal assignment
    /// shrine→slot1, basic→slot0. This case is the regression sentinel for a
    /// greedy rewrite.
    #[test]
    fn match_each_filter_backtracks_on_overlapping_slots() {
        let mut state = GameState::new_two_player(42);
        let basic = add_library_land(&mut state, 1, PlayerId(0), "Forest", true);
        let shrine = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Honden".to_string(),
            Zone::Library,
        );
        {
            let obj = state.objects.get_mut(&shrine).unwrap();
            obj.card_types.core_types = vec![CoreType::Enchantment];
            obj.card_types.subtypes.push("Shrine".to_string());
        }

        // slot0 matches a basic land OR a Shrine; slot1 matches only a Shrine.
        let basic_or_shrine = TargetFilter::Typed(TypedFilter {
            type_filters: vec![TypeFilter::AnyOf(vec![
                TypeFilter::Land,
                TypeFilter::Subtype("Shrine".to_string()),
            ])],
            controller: None,
            properties: vec![],
        });
        let shrine_only = TargetFilter::Typed(TypedFilter {
            type_filters: vec![TypeFilter::Subtype("Shrine".to_string())],
            controller: None,
            properties: vec![],
        });
        let constraint = SearchSelectionConstraint::MatchEachFilter {
            filters: vec![basic_or_shrine, shrine_only],
        };

        // Chosen order [shrine, basic]: only the backtracking assignment
        // (shrine→slot1, basic→slot0) is valid. A greedy first-match returns
        // false here.
        assert!(selection_satisfies_constraint(
            &state,
            &[shrine, basic],
            &constraint
        ));
    }

    /// CR 701.23d: a pure-quantity (`None`) search is unaffected by the partial-
    /// find relaxation — any size remains legal there, as before, because the
    /// count bound is enforced separately at the submission guard.
    #[test]
    fn none_constraint_unaffected_by_partial_find_relaxation() {
        let mut state = GameState::new_two_player(42);
        let a = add_library_creature(&mut state, 1, PlayerId(0), "A");
        let b = add_library_creature(&mut state, 2, PlayerId(0), "B");
        let constraint = SearchSelectionConstraint::None;
        assert!(selection_satisfies_constraint(&state, &[], &constraint));
        assert!(selection_satisfies_constraint(&state, &[a], &constraint));
        assert!(selection_satisfies_constraint(&state, &[a, b], &constraint));
        assert!(!constraint.permits_partial_find());
    }

    /// CR 107.3a + CR 601.2b: Nature's Rhythm — search for a creature card with mana
    /// value X or less. With X=4, only CMC-≤-4 creatures should be selectable,
    /// regardless of what's in the library.
    #[test]
    fn natures_rhythm_x_mana_value_restricts_search_targets() {
        let mut state = GameState::new_two_player(42);
        let cmc2 = add_library_creature_with_cmc(&mut state, 1, PlayerId(0), "Small", 2);
        let cmc4 = add_library_creature_with_cmc(&mut state, 2, PlayerId(0), "Mid", 4);
        add_library_creature_with_cmc(&mut state, 3, PlayerId(0), "Large", 5);
        add_library_creature_with_cmc(&mut state, 4, PlayerId(0), "Behemoth", 8);

        let filter =
            TargetFilter::Typed(TypedFilter::creature().properties(vec![FilterProp::Cmc {
                comparator: crate::types::ability::Comparator::LE,
                value: QuantityExpr::Ref {
                    qty: QuantityRef::Variable {
                        name: "X".to_string(),
                    },
                },
            }]));
        let mut ability = ResolvedAbility::new(
            Effect::SearchLibrary {
                filter,
                count: QuantityExpr::Fixed { value: 1 },
                reveal: false,
                target_player: None,
                selection_constraint: SearchSelectionConstraint::None,
                split: None,
                zone_selection: Default::default(),
                source_zones: vec![crate::types::zones::Zone::Library],
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        ability.chosen_x = Some(4);

        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        match &state.waiting_for {
            WaitingFor::SearchChoice { cards, .. } => {
                assert_eq!(cards.len(), 2, "Expected only CMC-2 and CMC-4 creatures");
                assert!(cards.contains(&cmc2));
                assert!(cards.contains(&cmc4));
            }
            other => panic!("Expected SearchChoice, got {:?}", other),
        }
    }

    /// CR 107.3b: X=0 restricts to CMC-0 creatures only.
    #[test]
    fn natures_rhythm_x_zero_restricts_to_cmc_zero_creatures() {
        use crate::types::ability::{FilterProp, QuantityExpr, QuantityRef};
        let mut state = GameState::new_two_player(42);
        let zero_cmc = add_library_creature_with_cmc(&mut state, 1, PlayerId(0), "Zero", 0);
        add_library_creature_with_cmc(&mut state, 2, PlayerId(0), "NonZero", 2);

        let filter =
            TargetFilter::Typed(TypedFilter::creature().properties(vec![FilterProp::Cmc {
                comparator: crate::types::ability::Comparator::LE,
                value: QuantityExpr::Ref {
                    qty: QuantityRef::Variable {
                        name: "X".to_string(),
                    },
                },
            }]));
        let mut ability = ResolvedAbility::new(
            Effect::SearchLibrary {
                filter,
                count: QuantityExpr::Fixed { value: 1 },
                reveal: false,
                target_player: None,
                selection_constraint: SearchSelectionConstraint::None,
                split: None,
                zone_selection: Default::default(),
                source_zones: vec![crate::types::zones::Zone::Library],
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        ability.chosen_x = Some(0);

        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        match &state.waiting_for {
            WaitingFor::SearchChoice { cards, .. } => {
                assert_eq!(cards.len(), 1);
                assert!(cards.contains(&zero_cmc));
            }
            other => panic!("Expected SearchChoice, got {:?}", other),
        }
    }

    /// CR 107.3a: `SearchLibrary.count = Variable("X")` with `chosen_x = 3` →
    /// `pick_count == 3`.
    #[test]
    fn search_library_with_x_count_picks_x_cards() {
        use crate::types::ability::{QuantityExpr, QuantityRef};
        let mut state = GameState::new_two_player(42);
        for i in 0..5 {
            add_library_creature(&mut state, 1 + i as u64, PlayerId(0), &format!("C{i}"));
        }

        let mut ability = ResolvedAbility::new(
            Effect::SearchLibrary {
                filter: TargetFilter::Typed(TypedFilter::creature()),
                count: QuantityExpr::Ref {
                    qty: QuantityRef::Variable {
                        name: "X".to_string(),
                    },
                },
                reveal: false,
                target_player: None,
                selection_constraint: SearchSelectionConstraint::None,
                split: None,
                zone_selection: Default::default(),
                source_zones: vec![crate::types::zones::Zone::Library],
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        ability.chosen_x = Some(3);

        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        match &state.waiting_for {
            WaitingFor::SearchChoice { count, .. } => {
                assert_eq!(*count, 3);
            }
            other => panic!("Expected SearchChoice, got {:?}", other),
        }
    }

    // === CR 701.23 + CR 609.3: CantSearchLibrary runtime enforcement tests ===

    use crate::types::ability::StaticDefinition;
    use crate::types::statics::{ProhibitionScope, StaticMode};

    fn add_cant_search_library_permanent(
        state: &mut GameState,
        controller: PlayerId,
        cause: ProhibitionScope,
        subject: SearchProhibitionSubject,
    ) -> ObjectId {
        let id = create_object(
            state,
            CardId(0xA51),
            controller,
            "Ashiok".to_string(),
            Zone::Battlefield,
        );
        let obj = state.objects.get_mut(&id).unwrap();
        obj.card_types.core_types.push(CoreType::Planeswalker);
        obj.entered_battlefield_turn = Some(0);
        obj.static_definitions
            .push(StaticDefinition::new(StaticMode::CantSearchLibrary {
                cause,
                subject,
            }));
        id
    }

    #[test]
    fn ashiok_muzzles_opponent_caused_search() {
        // CR 701.23 + CR 609.3: Ashiok on P0's battlefield (cause=Opponents). A P1
        // spell/ability resolving into a search is muzzled: no library inspection,
        // no turn-flag mutation, no SearchChoice state transition.
        let mut state = GameState::new_two_player(42);
        add_cant_search_library_permanent(
            &mut state,
            PlayerId(0),
            ProhibitionScope::Opponents,
            SearchProhibitionSubject::CauseController,
        );

        // P1 library contains searchable creatures.
        let _bear = add_library_creature(&mut state, 1, PlayerId(1), "Bear");
        let _runeclaw = add_library_creature(&mut state, 2, PlayerId(1), "Runeclaw Bear");

        // Ability controller = P1 (the opponent of Ashiok's controller).
        let ability = ResolvedAbility::new(
            Effect::SearchLibrary {
                filter: TargetFilter::Typed(TypedFilter::creature()),
                count: QuantityExpr::Fixed { value: 1 },
                reveal: false,
                target_player: None,
                selection_constraint: SearchSelectionConstraint::None,
                split: None,
                zone_selection: Default::default(),
                source_zones: vec![crate::types::zones::Zone::Library],
            },
            vec![],
            ObjectId(9999),
            PlayerId(1),
        );

        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        // CR 609.3: No progress. No PlayerPerformedAction::SearchedLibrary event,
        // no turn-flag mutation, no SearchChoice waiting state.
        assert!(
            !events.iter().any(
                |e| matches!(e, GameEvent::PlayerPerformedAction { action, .. }
                    if matches!(action, PlayerActionKind::SearchedLibrary))
            ),
            "Muzzled search must NOT emit PlayerPerformedAction::SearchedLibrary"
        );
        assert!(
            !state
                .players_who_searched_library_this_turn
                .contains(&PlayerId(1)),
            "Muzzled search must NOT mark the turn-tracking flag"
        );
        assert!(
            !matches!(state.waiting_for, WaitingFor::SearchChoice { .. }),
            "Muzzled search must NOT transition to SearchChoice"
        );
        // EffectResolved is emitted so downstream bookkeeping sees a completed (no-op) effect.
        assert!(
            events.iter().any(|e| matches!(
                e,
                GameEvent::EffectResolved {
                    kind: EffectKind::SearchLibrary,
                    ..
                }
            )),
            "Muzzled search must emit a completed EffectResolved event (CR 609.3 no-op)"
        );
    }

    #[test]
    fn muzzled_mixed_search_keeps_hand_knowledge_without_library_provenance() {
        let mut state = GameState::new_two_player(42);
        add_cant_search_library_permanent(
            &mut state,
            PlayerId(1),
            ProhibitionScope::Opponents,
            SearchProhibitionSubject::CauseController,
        );
        let hand_match = create_object(
            &mut state,
            CardId(81),
            PlayerId(0),
            "Target".to_string(),
            Zone::Hand,
        );
        let hand_nonmatch = create_object(
            &mut state,
            CardId(82),
            PlayerId(0),
            "Other".to_string(),
            Zone::Hand,
        );
        let library_match = create_object(
            &mut state,
            CardId(83),
            PlayerId(0),
            "Target".to_string(),
            Zone::Library,
        );
        let ability = make_multi_zone_named_search("Target", vec![Zone::Hand, Zone::Library]);
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        let record = state.active_library_searches.get(&PlayerId(0)).unwrap();
        assert_eq!(record.searched_zone_owner(), PlayerId(0));
        assert_eq!(record.effective_library_owner(), None);
        assert!(record.looked_at().iter().any(|(_, zone, identity)| {
            *zone == Zone::Hand && identity.object_id == hand_match
        }));
        assert!(record.looked_at().iter().any(|(_, zone, identity)| {
            *zone == Zone::Hand && identity.object_id == hand_nonmatch
        }));
        assert!(!record.looked_at().iter().any(
            |(_, zone, identity)| *zone == Zone::Library || identity.object_id == library_match
        ));
        assert!(matches!(
            state.waiting_for,
            WaitingFor::SearchChoice { ref cards, .. } if cards == &[hand_match]
        ));
        assert!(state
            .active_search_decision_controls
            .get(&PlayerId(0))
            .is_some());
        assert!(!events.iter().any(|event| matches!(
            event,
            GameEvent::PlayerPerformedAction {
                action: PlayerActionKind::SearchedLibrary,
                ..
            }
        )));
        assert!(events.iter().any(|event| matches!(
            event,
            GameEvent::HiddenSearchViewed { cards, .. }
                if cards.iter().all(|card| card.zone == Zone::Hand)
                    && cards.len() == 2
        )));
    }

    #[test]
    fn unprohibited_mixed_search_records_effective_library_and_real_tracking() {
        let mut state = GameState::new_two_player(42);
        let hand_match = create_object(
            &mut state,
            CardId(84),
            PlayerId(0),
            "Target".to_string(),
            Zone::Hand,
        );
        let library_match = create_object(
            &mut state,
            CardId(85),
            PlayerId(0),
            "Target".to_string(),
            Zone::Library,
        );
        let ability = make_multi_zone_named_search("Target", vec![Zone::Hand, Zone::Library]);
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        let record = state.active_library_searches.get(&PlayerId(0)).unwrap();
        assert_eq!(record.effective_library_owner(), Some(PlayerId(0)));
        assert!(record
            .looked_at()
            .iter()
            .any(|(_, zone, identity)| *zone == Zone::Hand && identity.object_id == hand_match));
        assert!(record.looked_at().iter().any(|(_, zone, identity)| {
            *zone == Zone::Library && identity.object_id == library_match
        }));
        assert!(events.iter().any(|event| matches!(
            event,
            GameEvent::PlayerPerformedAction {
                player_id: PlayerId(0),
                action: PlayerActionKind::SearchedLibrary,
                ..
            }
        )));
        assert!(state
            .players_who_searched_library_this_turn
            .contains(&PlayerId(0)));
    }

    #[test]
    fn nested_search_rejects_before_mutating_outer_session() {
        let mut state = GameState::new_two_player(42);
        add_library_creature(&mut state, 86, PlayerId(0), "Target");
        let ability = make_search_ability(TargetFilter::Any, 1);
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();
        let outer_state = state.clone();
        let outer_events = events.clone();

        assert_eq!(
            resolve(&mut state, &ability, &mut events),
            Err(EffectError::SearchAlreadyActive)
        );
        assert_eq!(state, outer_state);
        assert_eq!(events, outer_events);

        assert_eq!(
            crate::game::effects::scoped_library_search::start(
                &mut state,
                &ability,
                &[PlayerId(0), PlayerId(1)],
                None,
                &mut events,
            ),
            Err(EffectError::SearchAlreadyActive)
        );
        assert_eq!(state, outer_state);
        assert_eq!(events, outer_events);
    }

    #[test]
    fn ordinary_resolve_rejects_pending_scoped_protocol_but_pure_preparation_remains_available() {
        use crate::types::game_state::{PendingScopedLibrarySearch, ScopedLibrarySearchPhase};

        let mut state = GameState::new_two_player(42);
        add_library_creature(&mut state, 87, PlayerId(0), "Target");
        let ability = make_search_ability(TargetFilter::Any, 1);
        state.pending_scoped_library_search = Some(PendingScopedLibrarySearch {
            completion: Default::default(),
            ability: Box::new(ability.clone()),
            phase: ScopedLibrarySearchPhase::CollectAcceptance {
                remaining_players: Vec::new(),
                accepted_players: Vec::new(),
                acceptance_authorities: Vec::new(),
                current_player: None,
            },
            after_scope: None,
        });
        let before = state.clone();
        let mut events = Vec::new();

        assert_eq!(
            resolve(&mut state, &ability, &mut events),
            Err(EffectError::SearchAlreadyActive)
        );
        assert_eq!(state, before);
        assert!(events.is_empty());

        let prepared = prepare_effective_search(&state, &ability)
            .expect("pure preparation must not consult protocol occupancy")
            .expect("search has one effective candidate");
        assert_eq!(prepared.candidates.len(), 1);
        assert_eq!(state, before);
    }

    #[test]
    fn ashiok_permits_own_controller_search() {
        // CR 701.23: Ashiok's static is `cause = Opponents`. Its own controller's
        // searches are not muzzled.
        let mut state = GameState::new_two_player(42);
        add_cant_search_library_permanent(
            &mut state,
            PlayerId(0),
            ProhibitionScope::Opponents,
            SearchProhibitionSubject::CauseController,
        );

        let _bear = add_library_creature(&mut state, 1, PlayerId(0), "Bear");

        // Ability controller = P0 (Ashiok's own controller).
        let ability = ResolvedAbility::new(
            Effect::SearchLibrary {
                filter: TargetFilter::Typed(TypedFilter::creature()),
                count: QuantityExpr::Fixed { value: 1 },
                reveal: false,
                target_player: None,
                selection_constraint: SearchSelectionConstraint::None,
                split: None,
                zone_selection: Default::default(),
                source_zones: vec![crate::types::zones::Zone::Library],
            },
            vec![],
            ObjectId(9998),
            PlayerId(0),
        );

        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        assert!(
            state
                .players_who_searched_library_this_turn
                .contains(&PlayerId(0)),
            "Non-muzzled search must mark the turn-tracking flag"
        );
        assert!(
            matches!(state.waiting_for, WaitingFor::SearchChoice { .. }),
            "Non-muzzled search must transition to SearchChoice"
        );
    }

    #[test]
    fn opponent_direct_search_muzzled() {
        // CR 701.23: "Your opponents can't search libraries." — cause=Opponents
        // muzzles an opponent's own library search (Mindlock Orb opponent variant).
        let mut state = GameState::new_two_player(42);
        add_cant_search_library_permanent(
            &mut state,
            PlayerId(0),
            ProhibitionScope::Opponents,
            SearchProhibitionSubject::Searcher,
        );

        let _bear = add_library_creature(&mut state, 1, PlayerId(1), "Bear");

        let ability = ResolvedAbility::new(
            Effect::SearchLibrary {
                filter: TargetFilter::Typed(TypedFilter::creature()),
                count: QuantityExpr::Fixed { value: 1 },
                reveal: false,
                target_player: None,
                selection_constraint: SearchSelectionConstraint::None,
                split: None,
                zone_selection: Default::default(),
                source_zones: vec![crate::types::zones::Zone::Library],
            },
            vec![],
            ObjectId(9996),
            PlayerId(1),
        );

        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        assert!(
            !state
                .players_who_searched_library_this_turn
                .contains(&PlayerId(1)),
            "Opponent direct search must be muzzled"
        );
        assert!(
            !matches!(state.waiting_for, WaitingFor::SearchChoice { .. }),
            "Muzzled search must NOT transition to SearchChoice"
        );
    }

    /// CR 101.2 + CR 608.2c: Mindlock Orb ("Players can't search libraries.") leaves a
    /// library-only search no card, so it publishes the same missing referent as an empty one.
    #[test]
    fn missing_referent_muzzled_search_stamps_the_transient_relay() {
        let mut state = GameState::new_two_player(42);
        add_cant_search_library_permanent(
            &mut state,
            PlayerId(1),
            ProhibitionScope::AllPlayers,
            SearchProhibitionSubject::Searcher,
        );
        let bear = add_library_creature(&mut state, 1, PlayerId(0), "Bear");
        let ability = make_search_ability(TargetFilter::Typed(TypedFilter::creature()), 1);
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();
        assert!(events.iter().any(|e| matches!(
            e,
            GameEvent::EffectResolved {
                kind: EffectKind::SearchLibrary,
                ..
            }
        )));
        assert!(!state
            .players_who_searched_library_this_turn
            .contains(&PlayerId(0)));
        assert_eq!(state.objects[&bear].zone, Zone::Library);
        assert_eq!(
            state.last_parent_target_missing_reason,
            Some(ParentTargetMissingReason::SearchLibrary)
        );
    }

    /// CR 608.2c + CR 701.23a: Assassin's Trophy-shape search with
    /// `target_player = Some(ParentTargetController)` + parent target = an
    /// opponent's permanent. The opponent (destroyed permanent's controller)
    /// is both the library owner AND the searcher — `WaitingFor::SearchChoice`
    /// must prompt them, and the turn-tracking flag must record them, not the
    /// caster.
    #[test]
    fn parent_target_controller_search_prompts_opponent() {
        let mut state = GameState::new_two_player(42);
        // Opponent (P1) owns the destroyed permanent and the library to search.
        let destroyed = create_object(
            &mut state,
            CardId(100),
            PlayerId(1),
            "Opponent Land".to_string(),
            Zone::Graveyard,
        );
        state.objects.get_mut(&destroyed).unwrap().controller = PlayerId(1);
        let _opp_basic = add_library_land(&mut state, 1, PlayerId(1), "Forest", true);

        // Caster (P0) casts the spell. Parent target is the destroyed permanent.
        let ability = ResolvedAbility::new(
            Effect::SearchLibrary {
                filter: TargetFilter::Typed(TypedFilter::land().properties(vec![
                    crate::types::ability::FilterProp::HasSupertype {
                        value: crate::types::card_type::Supertype::Basic,
                    },
                ])),
                count: QuantityExpr::Fixed { value: 1 },
                reveal: false,
                target_player: Some(TargetFilter::ParentTargetController),
                selection_constraint: SearchSelectionConstraint::None,
                split: None,
                zone_selection: Default::default(),
                source_zones: vec![crate::types::zones::Zone::Library],
            },
            vec![TargetRef::Object(destroyed)],
            ObjectId(9997),
            PlayerId(0),
        );

        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        match &state.waiting_for {
            WaitingFor::SearchChoice { player, .. } => assert_eq!(
                *player,
                PlayerId(1),
                "SearchChoice must prompt the destroyed permanent's controller (opponent), not the caster"
            ),
            other => panic!("expected SearchChoice, got {:?}", other),
        }
        assert!(
            state
                .players_who_searched_library_this_turn
                .contains(&PlayerId(1)),
            "turn-tracking flag must record the searcher (opponent)"
        );
        assert!(
            !state
                .players_who_searched_library_this_turn
                .contains(&PlayerId(0)),
            "caster did NOT search — turn-tracking flag must not record them"
        );
    }

    /// CR 608.2h + CR 701.23a: if the parent target has already left the object
    /// map, "its controller may search" must use the target's LKI controller,
    /// not fall back to the caster.
    #[test]
    fn parent_target_controller_search_uses_lki_for_missing_target() {
        let mut state = GameState::new_two_player(42);
        let destroyed = create_object(
            &mut state,
            CardId(100),
            PlayerId(1),
            "Destroyed Token".to_string(),
            Zone::Graveyard,
        );
        let lki = state.objects[&destroyed].snapshot_for_mana_spent();
        state.lki_cache.insert(destroyed, lki);
        state.objects.remove(&destroyed);
        let _opp_basic = add_library_land(&mut state, 1, PlayerId(1), "Forest", true);

        let ability = ResolvedAbility::new(
            Effect::SearchLibrary {
                filter: TargetFilter::Typed(TypedFilter::land().properties(vec![
                    crate::types::ability::FilterProp::HasSupertype {
                        value: crate::types::card_type::Supertype::Basic,
                    },
                ])),
                count: QuantityExpr::Fixed { value: 1 },
                reveal: false,
                target_player: Some(TargetFilter::ParentTargetController),
                selection_constraint: SearchSelectionConstraint::None,
                split: None,
                zone_selection: Default::default(),
                source_zones: vec![crate::types::zones::Zone::Library],
            },
            vec![TargetRef::Object(destroyed)],
            ObjectId(9997),
            PlayerId(0),
        );

        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        match &state.waiting_for {
            WaitingFor::SearchChoice { player, .. } => assert_eq!(
                *player,
                PlayerId(1),
                "LKI must identify the missing parent target's controller"
            ),
            other => panic!("expected SearchChoice, got {other:?}"),
        }
        assert!(state
            .players_who_searched_library_this_turn
            .contains(&PlayerId(1)));
        assert!(!state
            .players_who_searched_library_this_turn
            .contains(&PlayerId(0)));
    }

    /// CR 701.23a: Praetor's Grasp-shape regression — "search target opponent's
    /// library". The caster picks through the opponent's library (searcher =
    /// caster). Guards against the new ParentTargetController resolver arm
    /// incorrectly re-routing all `target_player`-set searches to the library
    /// owner.
    #[test]
    fn target_opponent_library_search_keeps_caster_as_searcher() {
        use crate::types::ability::{ControllerRef, TypedFilter};
        let mut state = GameState::new_two_player(42);
        let _opp_card = add_library_creature(&mut state, 1, PlayerId(1), "Bribed Bear");

        // "Search target opponent's library" — caster = P0, targeted player = P1.
        let ability = ResolvedAbility::new(
            Effect::SearchLibrary {
                filter: TargetFilter::Typed(TypedFilter::creature()),
                count: QuantityExpr::Fixed { value: 1 },
                reveal: false,
                target_player: Some(TargetFilter::Typed(
                    TypedFilter::default().controller(ControllerRef::Opponent),
                )),
                selection_constraint: SearchSelectionConstraint::None,
                split: None,
                zone_selection: Default::default(),
                source_zones: vec![crate::types::zones::Zone::Library],
            },
            vec![TargetRef::Player(PlayerId(1))],
            ObjectId(9996),
            PlayerId(0),
        );

        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        match &state.waiting_for {
            WaitingFor::SearchChoice { player, .. } => assert_eq!(
                *player,
                PlayerId(0),
                "Praetor's Grasp-style search: the CASTER browses the opponent's library"
            ),
            other => panic!("expected SearchChoice, got {:?}", other),
        }
        assert!(
            state
                .players_who_searched_library_this_turn
                .contains(&PlayerId(0)),
            "caster is the searcher for 'search target opponent's library'"
        );
    }

    /// CR 701.23a + CR 608.2c: Mornsong Aria / Maralen of the Mornsong — "that
    /// player ... searches their library". Under a draw-step trigger scoped to
    /// the opponent, the opponent browses their own library; the trigger's
    /// controller must not pick the card for them.
    #[test]
    fn scoped_player_search_makes_the_scoped_player_the_searcher() {
        let mut state = GameState::new_two_player(42);
        let _own_card = add_library_creature(&mut state, 2, PlayerId(0), "Controller Bear");
        let opp_card = add_library_creature(&mut state, 1, PlayerId(1), "Scoped Bear");

        let mut ability = ResolvedAbility::new(
            Effect::SearchLibrary {
                filter: TargetFilter::Any,
                count: QuantityExpr::Fixed { value: 1 },
                reveal: false,
                target_player: Some(TargetFilter::ScopedPlayer),
                selection_constraint: SearchSelectionConstraint::None,
                split: None,
                zone_selection: Default::default(),
                source_zones: vec![crate::types::zones::Zone::Library],
            },
            vec![],
            ObjectId(9995),
            PlayerId(0),
        );
        ability.scoped_player = Some(PlayerId(1));

        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        match &state.waiting_for {
            WaitingFor::SearchChoice { player, cards, .. } => {
                assert_eq!(
                    *player,
                    PlayerId(1),
                    "the scoped player searches their own library"
                );
                assert_eq!(cards.as_slice(), [opp_card], "the scoped player's library");
            }
            other => panic!("expected SearchChoice, got {other:?}"),
        }
        assert!(state
            .players_who_searched_library_this_turn
            .contains(&PlayerId(1)));
        assert!(!state
            .players_who_searched_library_this_turn
            .contains(&PlayerId(0)));
    }

    #[test]
    fn cross_owner_graveyard_search_records_owner_without_hidden_tuples() {
        use crate::types::ability::ControllerRef;
        let mut state = GameState::new_two_player(42);
        let card = create_object(
            &mut state,
            CardId(88),
            PlayerId(1),
            "Opponent grave card".to_string(),
            Zone::Graveyard,
        );
        let ability = ResolvedAbility::new(
            Effect::SearchLibrary {
                filter: TargetFilter::Any,
                count: QuantityExpr::Fixed { value: 1 },
                reveal: false,
                target_player: Some(TargetFilter::Typed(
                    TypedFilter::default().controller(ControllerRef::Opponent),
                )),
                selection_constraint: SearchSelectionConstraint::None,
                split: None,
                zone_selection: Default::default(),
                source_zones: vec![Zone::Graveyard],
            },
            vec![TargetRef::Player(PlayerId(1))],
            ObjectId(9988),
            PlayerId(0),
        );

        resolve(&mut state, &ability, &mut Vec::new()).unwrap();

        assert!(state.active_library_searches.is_empty());
        let decision = state
            .active_search_decision_controls
            .get(&PlayerId(0))
            .unwrap();
        assert_eq!(decision.searched_zone_owner, PlayerId(1));
        assert!(matches!(
            &state.waiting_for,
            WaitingFor::SearchChoice { cards, .. } if cards.as_slice() == [card]
        ));
    }

    #[test]
    fn cross_owner_empty_hand_plus_graveyard_search_retains_owner_provenance() {
        use crate::types::ability::ControllerRef;
        let mut state = GameState::new_two_player(42);
        let card = create_object(
            &mut state,
            CardId(89),
            PlayerId(1),
            "Only grave candidate".to_string(),
            Zone::Graveyard,
        );
        let ability = ResolvedAbility::new(
            Effect::SearchLibrary {
                filter: TargetFilter::Any,
                count: QuantityExpr::Fixed { value: 1 },
                reveal: false,
                target_player: Some(TargetFilter::Typed(
                    TypedFilter::default().controller(ControllerRef::Opponent),
                )),
                selection_constraint: SearchSelectionConstraint::None,
                split: None,
                zone_selection: Default::default(),
                source_zones: vec![Zone::Hand, Zone::Graveyard],
            },
            vec![TargetRef::Player(PlayerId(1))],
            ObjectId(9989),
            PlayerId(0),
        );

        resolve(&mut state, &ability, &mut Vec::new()).unwrap();

        assert!(state.active_library_searches.is_empty());
        assert_eq!(
            state
                .active_search_decision_controls
                .get(&PlayerId(0))
                .unwrap()
                .searched_zone_owner,
            PlayerId(1)
        );
        assert!(matches!(
            &state.waiting_for,
            WaitingFor::SearchChoice { cards, .. } if cards.as_slice() == [card]
        ));
    }

    // === CR 701.23f + CR 614.1a: RestrictLibrarySearchToTop runtime enforcement ===

    fn add_restrict_search_to_top_permanent(
        state: &mut GameState,
        controller: PlayerId,
        who: ProhibitionScope,
        count: u32,
    ) -> ObjectId {
        let id = create_object(
            state,
            CardId(0xAE7),
            controller,
            "Aven Mindcensor".to_string(),
            Zone::Battlefield,
        );
        let obj = state.objects.get_mut(&id).unwrap();
        obj.card_types.core_types.push(CoreType::Creature);
        obj.entered_battlefield_turn = Some(0);
        obj.static_definitions.push(StaticDefinition::new(
            StaticMode::RestrictLibrarySearchToTop { who, count },
        ));
        id
    }

    /// Stack `count` creatures into `owner`'s library and return their ids in
    /// top→bottom order (`library[0]` is the top — see zones.rs).
    fn stack_library_creatures(
        state: &mut GameState,
        owner: PlayerId,
        count: u64,
        base_id: u64,
    ) -> Vec<ObjectId> {
        (0..count)
            .map(|i| add_library_creature(state, base_id + i, owner, &format!("Stacked {i}")))
            .collect()
    }

    #[test]
    fn aven_caps_opponent_search_to_top_four() {
        // CR 701.23f + CR 614.1a: P0 controls Aven (who=Opponents). P1 (opponent)
        // searches their own ≥6-card library — only the top 4 cards are offered;
        // the bottom cards are excluded. Revert-fail: without truncation all 6
        // would be offered.
        let mut state = GameState::new_two_player(42);
        add_restrict_search_to_top_permanent(
            &mut state,
            PlayerId(0),
            ProhibitionScope::Opponents,
            4,
        );
        let lib = stack_library_creatures(&mut state, PlayerId(1), 6, 1);

        let ability = ResolvedAbility::new(
            Effect::SearchLibrary {
                filter: TargetFilter::Typed(TypedFilter::creature()),
                count: QuantityExpr::Fixed { value: 1 },
                reveal: false,
                target_player: None,
                selection_constraint: SearchSelectionConstraint::None,
                split: None,
                zone_selection: Default::default(),
                source_zones: vec![crate::types::zones::Zone::Library],
            },
            vec![],
            ObjectId(9990),
            PlayerId(1),
        );

        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        match &state.waiting_for {
            WaitingFor::SearchChoice { cards, .. } => {
                assert_eq!(cards.len(), 4, "only the top 4 library cards are offered");
                for top in &lib[0..4] {
                    assert!(cards.contains(top), "top-4 card must be offered");
                }
                for bottom in &lib[4..6] {
                    assert!(
                        !cards.contains(bottom),
                        "bottom cards beyond the top 4 must be excluded"
                    );
                }
            }
            other => panic!("expected SearchChoice, got {other:?}"),
        }
    }

    #[test]
    fn aven_does_not_cap_controllers_own_search() {
        // CR 701.23f: Aven's `who = Opponents`. The controller's OWN search is not
        // restricted — all cards are offered.
        let mut state = GameState::new_two_player(42);
        add_restrict_search_to_top_permanent(
            &mut state,
            PlayerId(0),
            ProhibitionScope::Opponents,
            4,
        );
        let _lib = stack_library_creatures(&mut state, PlayerId(0), 6, 1);

        let ability = make_search_ability(TargetFilter::Typed(TypedFilter::creature()), 1);
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        match &state.waiting_for {
            WaitingFor::SearchChoice { cards, .. } => assert_eq!(
                cards.len(),
                6,
                "the controller's own search sees the whole library"
            ),
            other => panic!("expected SearchChoice, got {other:?}"),
        }
    }

    #[test]
    fn aven_cap_below_library_size_offers_all_cards() {
        // CR 701.23f: a library with fewer than N cards is searched in full —
        // take(n) clamps to the available count.
        let mut state = GameState::new_two_player(42);
        add_restrict_search_to_top_permanent(
            &mut state,
            PlayerId(0),
            ProhibitionScope::Opponents,
            4,
        );
        let lib = stack_library_creatures(&mut state, PlayerId(1), 2, 1);

        let ability = ResolvedAbility::new(
            Effect::SearchLibrary {
                filter: TargetFilter::Typed(TypedFilter::creature()),
                count: QuantityExpr::Fixed { value: 1 },
                reveal: false,
                target_player: None,
                selection_constraint: SearchSelectionConstraint::None,
                split: None,
                zone_selection: Default::default(),
                source_zones: vec![crate::types::zones::Zone::Library],
            },
            vec![],
            ObjectId(9991),
            PlayerId(1),
        );

        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        match &state.waiting_for {
            WaitingFor::SearchChoice { cards, .. } => {
                assert_eq!(cards.len(), 2, "all available cards offered when < N");
                assert!(cards.contains(&lib[0]) && cards.contains(&lib[1]));
            }
            other => panic!("expected SearchChoice, got {other:?}"),
        }
    }

    #[test]
    fn aven_caps_by_searcher_not_library_owner() {
        // CR 701.23f: P0 controls Aven. P1 (opponent of P0) searches P2's library
        // (searcher ≠ owner). The cap keys off the SEARCHER (P1, an opponent of
        // Aven's controller), so the top-4 limit still applies to P2's library.
        let mut state = GameState::new(crate::types::format::FormatConfig::standard(), 3, 42);
        add_restrict_search_to_top_permanent(
            &mut state,
            PlayerId(0),
            ProhibitionScope::Opponents,
            4,
        );
        let lib = stack_library_creatures(&mut state, PlayerId(2), 6, 1);

        // P1 casts "search target opponent's library" targeting P2; searcher = P1.
        let ability = ResolvedAbility::new(
            Effect::SearchLibrary {
                filter: TargetFilter::Typed(TypedFilter::creature()),
                count: QuantityExpr::Fixed { value: 1 },
                reveal: false,
                target_player: Some(TargetFilter::Typed(
                    crate::types::ability::TypedFilter::default()
                        .controller(crate::types::ability::ControllerRef::Opponent),
                )),
                selection_constraint: SearchSelectionConstraint::None,
                split: None,
                zone_selection: Default::default(),
                source_zones: vec![crate::types::zones::Zone::Library],
            },
            vec![TargetRef::Player(PlayerId(2))],
            ObjectId(9992),
            PlayerId(1),
        );

        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        match &state.waiting_for {
            WaitingFor::SearchChoice { player, cards, .. } => {
                assert_eq!(
                    *player,
                    PlayerId(1),
                    "searcher (caster P1) browses P2's library"
                );
                assert_eq!(
                    cards.len(),
                    4,
                    "cap keyed by searcher applies to P2's library"
                );
                for bottom in &lib[4..6] {
                    assert!(!cards.contains(bottom));
                }
            }
            other => panic!("expected SearchChoice, got {other:?}"),
        }
    }

    #[test]
    fn aven_caps_only_library_portion_of_multi_zone_search() {
        // CR 701.23f + CR 609.3: an opponent's multi-zone search (graveyard +
        // library) has ONLY the library portion capped; graveyard cards are all
        // offered.
        let mut state = GameState::new_two_player(42);
        add_restrict_search_to_top_permanent(
            &mut state,
            PlayerId(0),
            ProhibitionScope::Opponents,
            4,
        );
        // P1 library: 6 "Target" creatures; only the top 4 should be offered.
        let lib: Vec<ObjectId> = (0..6)
            .map(|i| {
                create_object(
                    &mut state,
                    CardId(1 + i),
                    PlayerId(1),
                    "Target".to_string(),
                    Zone::Library,
                )
            })
            .collect();
        // P1 graveyard: 3 "Target" cards; all should be offered (uncapped).
        let gy: Vec<ObjectId> = (0..3)
            .map(|i| {
                create_object(
                    &mut state,
                    CardId(100 + i),
                    PlayerId(1),
                    "Target".to_string(),
                    Zone::Graveyard,
                )
            })
            .collect();

        let ability = ResolvedAbility::new(
            Effect::SearchLibrary {
                filter: TargetFilter::Typed(TypedFilter::default().properties(vec![
                    FilterProp::Named {
                        name: "Target".to_string(),
                    },
                ])),
                count: QuantityExpr::Fixed { value: 1 },
                reveal: false,
                target_player: None,
                selection_constraint: SearchSelectionConstraint::None,
                split: None,
                zone_selection: Default::default(),
                source_zones: vec![Zone::Graveyard, Zone::Library],
            },
            vec![],
            ObjectId(9993),
            PlayerId(1),
        );

        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        match &state.waiting_for {
            WaitingFor::SearchChoice { cards, .. } => {
                // 4 (top of library) + 3 (whole graveyard) = 7.
                assert_eq!(
                    cards.len(),
                    7,
                    "library capped to top 4; graveyard uncapped"
                );
                for top in &lib[0..4] {
                    assert!(cards.contains(top));
                }
                for bottom in &lib[4..6] {
                    assert!(!cards.contains(bottom), "library bottom cards excluded");
                }
                for g in &gy {
                    assert!(cards.contains(g), "every graveyard card is offered");
                }
            }
            other => panic!("expected SearchChoice, got {other:?}"),
        }
    }

    #[test]
    fn aven_capped_search_still_tracks_and_preserves_whole_library() {
        // CR 701.23f: a restricted search still records the searcher in the
        // per-turn tracking AND the whole library is preserved (the separate
        // shuffle chain step would still see every card; truncation only filters
        // the candidate set, not the zone contents).
        let mut state = GameState::new_two_player(42);
        add_restrict_search_to_top_permanent(
            &mut state,
            PlayerId(0),
            ProhibitionScope::Opponents,
            4,
        );
        let lib = stack_library_creatures(&mut state, PlayerId(1), 6, 1);

        let ability = ResolvedAbility::new(
            Effect::SearchLibrary {
                filter: TargetFilter::Typed(TypedFilter::creature()),
                count: QuantityExpr::Fixed { value: 1 },
                reveal: false,
                target_player: None,
                selection_constraint: SearchSelectionConstraint::None,
                split: None,
                zone_selection: Default::default(),
                source_zones: vec![crate::types::zones::Zone::Library],
            },
            vec![],
            ObjectId(9994),
            PlayerId(1),
        );

        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        assert!(
            events.iter().any(|e| matches!(
                e,
                GameEvent::PlayerPerformedAction {
                    player_id,
                    action: PlayerActionKind::SearchedLibrary,
                    ..
                } if *player_id == PlayerId(1)
            )),
            "CR 701.23f: a restricted (replaced) search still fires SearchedLibrary"
        );
        assert!(
            state
                .players_who_searched_library_this_turn
                .contains(&PlayerId(1)),
            "CR 701.23f: per-turn tracking records the restricted searcher"
        );
        let p1 = state.players.iter().find(|p| p.id == PlayerId(1)).unwrap();
        assert_eq!(
            p1.library.len(),
            6,
            "CR 701.23f: the whole library is intact — the shuffle tail sees every card"
        );
        for card in &lib {
            assert!(p1.library.contains(card));
        }
    }

    #[test]
    fn two_aven_sources_still_cap_to_top_four() {
        // CR 701.23f: two Aven Mindcensors → min(4, 4) = 4. The minimum-stacking
        // is idempotent for equal counts.
        let mut state = GameState::new_two_player(42);
        add_restrict_search_to_top_permanent(
            &mut state,
            PlayerId(0),
            ProhibitionScope::Opponents,
            4,
        );
        add_restrict_search_to_top_permanent(
            &mut state,
            PlayerId(0),
            ProhibitionScope::Opponents,
            4,
        );
        let _lib = stack_library_creatures(&mut state, PlayerId(1), 6, 1);

        let ability = ResolvedAbility::new(
            Effect::SearchLibrary {
                filter: TargetFilter::Typed(TypedFilter::creature()),
                count: QuantityExpr::Fixed { value: 1 },
                reveal: false,
                target_player: None,
                selection_constraint: SearchSelectionConstraint::None,
                split: None,
                zone_selection: Default::default(),
                source_zones: vec![crate::types::zones::Zone::Library],
            },
            vec![],
            ObjectId(9995),
            PlayerId(1),
        );

        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        match &state.waiting_for {
            WaitingFor::SearchChoice { cards, .. } => {
                assert_eq!(cards.len(), 4, "two equal sources still cap to top 4")
            }
            other => panic!("expected SearchChoice, got {other:?}"),
        }
    }

    #[test]
    fn known_search_library_owner_fails_closed_for_a_declared_player() {
        let searching = |target_player: TargetFilter| {
            let mut ability = make_search_ability(TargetFilter::Any, 1);
            if let Effect::SearchLibrary {
                target_player: slot,
                ..
            } = &mut ability.effect
            {
                *slot = Some(target_player);
            }
            ability.targets = vec![TargetRef::Player(PlayerId(1))];
            ability
        };
        assert_eq!(
            known_search_library_owner(&searching(TargetFilter::Player)),
            Some(PlayerId(1)),
            "reach guard: the first announced player is the owner for a plain player target"
        );
        assert_eq!(
            known_search_library_owner(&searching(TargetFilter::DeclaredPlayer {
                group: crate::types::ability::ChosenGroupId(
                    crate::types::ability::ChosenGroupId::DECLARED_PLAYER_BASE
                ),
            })),
            None
        );
    }
}
