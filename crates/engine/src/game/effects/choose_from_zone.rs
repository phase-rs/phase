use std::collections::BTreeMap;

use crate::types::game_state::RandomDraw;
use rand::seq::IndexedRandom; // rand 0.9: `choose_multiple` on `[T]` lives here.

use crate::game::filter::{matches_target_filter, scan_linked_pile, FilterContext};
use crate::game::game_object::ObjectIncarnationRefExt;
use crate::game::players;
use crate::game::topology;
use crate::types::ability::{
    effect_refs_parent_target, keyed_target_pin_is_current, CardSelectionMode, ChoiceRepetition,
    ChooseFromZoneConstraint, Effect, EffectError, EffectKind, ForEachCategoryAction,
    InstructionResultDeclaration, ParentTargetMissingReason, PerPlayerScope,
    ReciprocalZoneChoiceRole, ResolvedAbility, TargetFilter, TargetRef, TurnOrderAnchor,
    TypedFilter, ZoneChoiceCandidateSource, ZoneChoiceChooser, ZoneChoiceGatherRole, ZoneOwner,
};
use crate::types::card_type::CoreType;
use crate::types::events::GameEvent;
use crate::types::game_state::{
    ChoiceResultBinding, GameState, InstructionResult, PendingChoiceResult,
    PendingPerPlayerZoneChoice, ResolvingTriggerContext, StackEntryKind, WaitingFor,
    ZoneOpponentChooserPurpose,
};
use crate::types::identifiers::{ObjectId, ObjectIncarnationRef, TrackedSetId};
use crate::types::player::PlayerId;
use crate::types::resolution::{PublicZoneChoice, PublicZoneChoices, PublicZoneObject};
use crate::types::zones::Zone;

/// CR 101.4 + CR 608.2d: each instructed player chooses one object (or up
/// to one) from a specified public pool. Reject an unsupported actor
/// and pool combination before the resolver can bind an empty or random pick.
pub(super) fn validate_distributed_choice(effect: &Effect) -> Result<(), EffectError> {
    match effect {
        Effect::ChooseFromZone {
            chooser: ZoneChoiceChooser::Each(choice),
            filter,
            up_to,
            zone_owner,
            zone: zone @ (Zone::Battlefield | Zone::Graveyard),
            additional_zones,
            candidate_source: ZoneChoiceCandidateSource::Direct,
            selection: CardSelectionMode::Chosen,
            count: 1,
            reciprocal_role: None,
            gather_role: None,
            constraint: None,
            ..
        } if additional_zones.is_empty()
            && match zone_owner {
                ZoneOwner::Each(pool_scope) => {
                    choice.scope() == *pool_scope
                        && choice.repetition() == ChoiceRepetition::Allowed
                        && matches!(
                            choice.scope(),
                            PerPlayerScope::AllPlayers | PerPlayerScope::Opponents
                        )
                }
                ZoneOwner::AllOwners => {
                    choice.scope() == PerPlayerScope::AllPlayers
                        && choice.repetition() == ChoiceRepetition::Allowed
                        && *zone == Zone::Battlefield
                }
                ZoneOwner::Controller => {
                    choice.scope() == PerPlayerScope::Opponents
                        && choice.repetition() == ChoiceRepetition::Distinct
                        && *zone == Zone::Graveyard
                        && !up_to
                        && filter.as_ref() == Some(&TargetFilter::Typed(TypedFilter::creature()))
                }
                ZoneOwner::TargetedPlayer | ZoneOwner::Opponent | ZoneOwner::ScopedPlayer => false,
            } =>
        {
            Ok(())
        }
        Effect::ChooseFromZone {
            chooser: ZoneChoiceChooser::Each(choice),
            zone: Zone::Library,
            zone_owner: ZoneOwner::Controller,
            additional_zones,
            filter: Some(TargetFilter::Typed(_)),
            candidate_source: ZoneChoiceCandidateSource::Tracked,
            selection: CardSelectionMode::Chosen,
            up_to: false,
            count: 1,
            reciprocal_role: None,
            gather_role: None,
            constraint: None,
            ..
        } if additional_zones.is_empty()
            && choice.scope() == PerPlayerScope::Opponents
            && choice.repetition() == ChoiceRepetition::Distinct =>
        {
            Ok(())
        }
        Effect::ChooseFromZone {
            chooser: ZoneChoiceChooser::Each(_),
            ..
        } => Err(EffectError::InvalidParam(
            "unsupported distributed ChooseFromZone actor or pool".into(),
        )),
        _ => Ok(()),
    }
}

/// CR 608.2d: Choose card(s) from a tracked set — player selects from exiled/revealed cards.
/// The available cards come from the most recent tracked set recorded by the parent effect
/// (e.g., ChangeZone to exile). The `chooser` field determines whether the controller or
/// an opponent makes the selection.
pub fn resolve(
    state: &mut GameState,
    ability: &ResolvedAbility,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    validate_distributed_choice(&ability.effect)?;
    let (
        count,
        zone,
        additional_zones,
        zone_owner,
        filter,
        chooser,
        candidate_source,
        reciprocal_role,
        up_to,
        constraint,
    ) = match &ability.effect {
        Effect::ChooseFromZone {
            count,
            zone,
            additional_zones,
            zone_owner,
            filter,
            chooser,
            candidate_source,
            reciprocal_role,
            up_to,
            constraint,
            ..
        } => (
            *count as usize,
            *zone,
            additional_zones.clone(),
            *zone_owner,
            filter.clone(),
            *chooser,
            *candidate_source,
            *reciprocal_role,
            *up_to,
            constraint.clone(),
        ),
        _ => return Err(EffectError::MissingParam("ChooseFromZone".to_string())),
    };

    // CR 401.2: a top-of-library pool is identified by the library's order
    // alone. No player looks at it or chooses from it, so it is settled whole
    // here, before the per-player and prompting paths below.
    if candidate_source == ZoneChoiceCandidateSource::LibraryTop {
        return resolve_library_top(state, ability, events);
    }
    // A gather role is honored only by the `LibraryTop` pick above and the
    // random single-owner `Direct` pick (`resolve_random_in_chain`). Every other
    // path refuses it before any prompt.
    if gather_role_of(&ability.effect).is_some() {
        return Err(EffectError::MissingParam(
            "ChooseFromZone gather_role on a path that does not gather".to_string(),
        ));
    }

    // CR 101.4 + CR 608.2c: "For each player, choose ... in that player's zone"
    // iterates every player in APNAP order, parking one choice per player and
    // accumulating each pick into the chain's tracked set. Routed here before
    // the single-pool path so the per-player prompts never collapse into one
    // candidate scan. Building block for Breach the Multiverse.
    // CR 102.3: `Each(OtherPlayers)` is the same iteration with the controller
    // excluded ("for each OTHER player" — Kaya, Spirits' Justice).
    let iteration_scope = match (chooser, zone_owner) {
        (ZoneChoiceChooser::Each(choice), _) => Some(choice.scope()),
        (_, ZoneOwner::Each(scope)) => Some(scope),
        _ => None,
    };
    if let Some(scope) = iteration_scope {
        // CR 608.2c + CR 608.2d: each pick rebinds the chain's tracked set, so
        // a `Tracked` pool ("For each opponent, choose a land card that player
        // owns exiled this way" — Ensign Pavel Chekov) is pinned to the set the
        // instruction names when the iteration begins. Every later player's
        // pool reads that pinned set, never the previous player's picks. (The
        // random pick reads every pool before it publishes.)
        let tracked_pool = (candidate_source == ZoneChoiceCandidateSource::Tracked)
            .then_some(state.chain_tracked_set_id)
            .flatten();
        let choice_result = match ability.declares_return_result {
            Some(InstructionResultDeclaration::Choice { id }) => {
                let occurrence = state
                    .active_return_result_occurrence
                    .ok_or_else(|| EffectError::MissingParam("choice-result occurrence".into()))?;
                let cohort = tracked_pool
                    .and_then(|set| state.tracked_object_sets.get(&set))
                    .into_iter()
                    .flatten()
                    .filter_map(|id| {
                        state
                            .objects
                            .get(id)
                            .map(|object| ObjectIncarnationRef::of(*id, object.incarnation))
                    })
                    .collect();
                Some(PendingChoiceResult {
                    producer: (occurrence, id),
                    cohort,
                    chosen: Vec::new(),
                })
            }
            Some(
                InstructionResultDeclaration::ZoneChanges(_)
                | InstructionResultDeclaration::Amount(_),
            )
            | None => None,
        };
        let anchor = match chooser {
            ZoneChoiceChooser::Each(_) => distributed_choice_anchor(state, ability),
            ZoneChoiceChooser::Controller
            | ZoneChoiceChooser::Opponent
            | ZoneChoiceChooser::OwningPlayer
            | ZoneChoiceChooser::ImmediatePriorSelectedCardOwner { .. }
            | ZoneChoiceChooser::DeclaredPlayer { .. } => None,
        };
        let mut cursor = PerPlayerCursor {
            prior_choices: Default::default(),
            completed_players: Vec::new(),
            deferred_substitutes: Default::default(),
            remaining: per_player_iteration_population(
                state,
                ability,
                scope,
                anchor,
                topology::SeatAdmission::Living,
            ),
            current: None,
            nominee: None,
            accumulated: false,
            tracked_pool,
            choice_result,
        };
        cursor.select_personal_anchor(state, ability, anchor)?;
        return advance_per_player_iteration(state, ability, cursor, events);
    }

    let cards = resolve_candidate_cards(
        state,
        ability,
        zone,
        &additional_zones,
        zone_owner,
        filter.as_ref(),
        candidate_source,
    )?;

    if matches!(reciprocal_role, Some(ReciprocalZoneChoiceRole::Consume)) {
        let choosing_player = resolve_chooser(state, ability, chooser)?;
        return present_bound_reciprocal_consumer(state, ability, cards, choosing_player, events);
    }

    // CR 608.2d: If there are no objects to choose from, skip the choice
    // (a player can't choose an option that's illegal or impossible).
    if cards.is_empty() || count == 0 {
        state.last_parent_target_missing_reason = Some(ParentTargetMissingReason::ChooseFromZone);
        events.push(GameEvent::EffectResolved {
            kind: EffectKind::ChooseFromZone,
            source_id: ability.source_id,
            subject: None,
        });
        return resolve_empty_reciprocal_producer(state, reciprocal_role);
    }

    // CR 608.2d: Determine who makes the choice. For `Chooser::Opponent` in a
    // multiplayer game with two or more live opponents (and no pre-targeted
    // opponent), the CONTROLLER first decides which opponent will make the
    // choice — "an opponent" is the controller's pick, exactly like clash's
    // opponent selection (CR 701.30b) and the pile-separation prompt (CR
    // 608.2d; `SeparatePilesChooseOpponent`). Plargg and Nassari's release
    // notes state the intent directly: "you choose which opponent gets to
    // choose one of the exiled nonland cards." Pausing on a typed prompt keeps
    // the decision out of APNAP defaults; the handler re-enters through
    // `resolve_with_choosing_player` with the picked opponent.
    if matches!(chooser, ZoneChoiceChooser::Opponent) && !has_targeted_opponent(ability) {
        // CR 608.2d: "The player can't choose an option that's illegal or impossible" —
        // a resolution-time CHOICE, not a target (CR 115.10a), so the candidate list is
        // the CHOOSABLE opponents. The pre-existing `!pl.is_eliminated` re-filter is left
        // in place: it is redundant with `is_alive` inside the authority, and removing a
        // redundant filter would turn a one-token routing into an unmeasured change.
        let candidates: Vec<PlayerId> = players::choosable_opponents(state, ability.controller)
            .into_iter()
            .filter(|&p| {
                state
                    .players
                    .iter()
                    .any(|pl| pl.id == p && !pl.is_eliminated)
            })
            .collect();
        if candidates.len() >= 2 {
            state.set_waiting_for(WaitingFor::ChooseFromZoneOpponentChooser {
                prior_choices: Default::default(),
                player: ability.controller,
                candidates,
                ability: Box::new(ability.clone()),
                purpose: crate::types::game_state::ZoneOpponentChooserPurpose::Ordinary,
                outside_game_subset: None,
                suspended_vote: None,
                suspended_auction: None,
            });
            events.push(GameEvent::EffectResolved {
                kind: EffectKind::ChooseFromZone,
                source_id: ability.source_id,
                subject: None,
            });
            return Ok(());
        }
    }
    let choosing_player = resolve_chooser(state, ability, chooser)?;
    let Some(choosing_player) = seat_living_chooser(state, ability, choosing_player) else {
        return Ok(());
    };
    // CR 801.5a (C3): the chooser half over the controller-gated pool — then
    // the same empty/clamp discipline as above (a pool the chooser half
    // empties is an impossible choice, CR 609.3, not an empty prompt).
    let cards =
        filter_candidates_to_chooser_range(state, ability.source_id, choosing_player, cards);
    if cards.is_empty() {
        state.last_parent_target_missing_reason = Some(ParentTargetMissingReason::ChooseFromZone);
        events.push(GameEvent::EffectResolved {
            kind: EffectKind::ChooseFromZone,
            source_id: ability.source_id,
            subject: None,
        });
        return resolve_empty_reciprocal_producer(state, reciprocal_role);
    }
    let clamped_count = count.min(cards.len());
    present_zone_choice(
        state,
        ability,
        cards,
        clamped_count,
        up_to,
        constraint,
        choosing_player,
        reciprocal_role,
        events,
    )
}

/// CR 800.4g + CR 800.4h: who makes a single zone choice that belongs to
/// `chooser`. A player still in the game makes their own. For one who has left,
/// the controller of `ability`'s object — or, when the controller has left too,
/// the next player in turn order after them — elects another player: the only
/// one there is, or, with several, whoever the election raised here names
/// (`None`). Its answer re-enters [`resolve_with_choosing_player`].
pub(crate) fn seat_living_chooser(
    state: &mut GameState,
    ability: &ResolvedAbility,
    chooser: PlayerId,
) -> Option<PlayerId> {
    if players::is_alive(state, chooser) {
        return Some(chooser);
    }
    let election = substitute_zone_chooser(state, ability, chooser);
    if let [only] = election.candidates[..] {
        return Some(only);
    }
    state.set_waiting_for(WaitingFor::ChooseFromZoneOpponentChooser {
        prior_choices: Default::default(),
        player: election.elector,
        candidates: election.candidates,
        ability: Box::new(ability.clone()),
        purpose: ZoneOpponentChooserPurpose::SubstituteChooser,
        outside_game_subset: None,
        suspended_vote: None,
        suspended_auction: None,
    });
    None
}

/// CR 800.4g + CR 800.4h + CR 608.2m: the player making the open zone choice of
/// `controller`'s object has left, and so has `controller`, so another player makes
/// it. The one who does is asked to choose among exactly the objects the prompt
/// offers now, whichever pool they were gathered from.
pub(crate) fn seat_substitute_for_open_choice(state: &mut GameState, controller: PlayerId) {
    let mut prompt = state.waiting_for.clone();
    let WaitingFor::ChooseFromZoneChoice {
        player,
        cards,
        count,
        up_to,
        constraint,
        source_id,
        ..
    } = &mut prompt
    else {
        return;
    };
    let mut zones: Vec<Zone> = Vec::new();
    for object in cards.iter().filter_map(|id| state.objects.get(id)) {
        if !zones.contains(&object.zone) {
            zones.push(object.zone);
        }
    }
    let Some((&zone, additional_zones)) = zones.split_first() else {
        return;
    };
    let choice = ResolvedAbility::new(
        Effect::ChooseFromZone {
            count: *count as u32,
            zone,
            additional_zones: additional_zones.to_vec(),
            zone_owner: ZoneOwner::Controller,
            filter: None,
            chooser: ZoneChoiceChooser::Controller,
            candidate_source: ZoneChoiceCandidateSource::ParentTargets,
            reciprocal_role: None,
            gather_role: None,
            up_to: *up_to,
            selection: CardSelectionMode::Chosen,
            constraint: constraint.clone(),
        },
        cards.iter().copied().map(TargetRef::Object).collect(),
        *source_id,
        controller,
    );
    if let Some(only) = seat_living_chooser(state, &choice, controller) {
        *player = only;
        state.set_waiting_for(prompt);
    }
}

/// CR 800.4g + CR 800.4h: the election of a substitute for `original`, who has
/// left with the single zone choice of `ability` still to make.
pub(crate) fn substitute_zone_chooser(
    state: &GameState,
    ability: &ResolvedAbility,
    original: PlayerId,
) -> players::SubstituteChooserElection {
    let controller = state
        .resolving_stack_entry
        .as_ref()
        .filter(|entry| entry.source_id == ability.source_id)
        .map_or(ability.controller, |entry| {
            crate::game::stack::resolving_object_controller(state, entry)
        });
    players::substitute_chooser_election_for_controller(
        state,
        controller,
        players::SubstituteChooserPreference::PreserveOpponentRelation { original },
        players::is_alive,
    )
}

/// CR 608.2c: whether `effect` chooses from a batch of objects handed to it as
/// `targets` (an earlier instruction's objects or a trigger event's).
pub(crate) fn chooses_from_parent_targets(effect: &Effect) -> bool {
    matches!(
        effect,
        Effect::ChooseFromZone {
            candidate_source: ZoneChoiceCandidateSource::ParentTargets,
            ..
        }
    )
}

/// CR 608.2c: whether `effect` moves the object(s) the preceding choice picked
/// ("exile it", "that player discards that card").
pub(crate) fn moves_the_pick(effect: &Effect) -> bool {
    matches!(
        effect,
        Effect::ChangeZone {
            target: TargetFilter::ParentTarget,
            ..
        } | Effect::Bounce {
            target: TargetFilter::ParentTarget,
            ..
        } | Effect::DiscardCard {
            target: TargetFilter::ParentTarget,
            ..
        }
    )
}

/// CR 608.2c + CR 609.3: whether the preceding choice's pick is the one object
/// `effect` acts on, so an empty pick does nothing: a move of the pick
/// ([`moves_the_pick`]) or a perpetual change to it (Wingbright Thief's "that
/// card perpetually gains").
pub(crate) fn acts_on_the_pick(effect: &Effect) -> bool {
    moves_the_pick(effect)
        || matches!(
            effect,
            Effect::ApplyPerpetual {
                target: TargetFilter::ParentTarget,
                ..
            }
        )
}

/// CR 608.2d: the one object a mandatory "one of them" pick has left,
/// with the move it feeds, so that the controller is not asked a question with
/// one answer. `None` when the choice is real, or when what follows is not a
/// plain move of the pick: an instruction after the move that reads the parent
/// target means the unchosen objects ("the other", Cannibalize) and takes the
/// prompt path, which supplies them.
pub(crate) fn forced_parent_target_move<'a>(
    state: &GameState,
    ability: &'a ResolvedAbility,
) -> Option<(ObjectId, &'a ResolvedAbility)> {
    let Effect::ChooseFromZone {
        count: 1,
        chooser: ZoneChoiceChooser::Controller,
        candidate_source: ZoneChoiceCandidateSource::ParentTargets,
        reciprocal_role: None,
        up_to: false,
        selection: CardSelectionMode::Chosen,
        ..
    } = &ability.effect
    else {
        return None;
    };
    let mover = ability
        .sub_ability
        .as_deref()
        .filter(|sub| moves_the_pick(&sub.effect))?;
    let later = std::iter::successors(mover.sub_ability.as_deref(), |node| {
        node.sub_ability.as_deref()
    });
    if later
        .into_iter()
        .any(|node| effect_refs_parent_target(&node.effect))
    {
        return None;
    }
    match zone_choice_candidates(state, ability).as_slice() {
        [only] => Some((*only, mover)),
        _ => None,
    }
}

/// CR 608.2d: whether the single zone choice of `ability` has anything left to
/// choose from.
pub(crate) fn zone_choice_has_candidates(state: &GameState, ability: &ResolvedAbility) -> bool {
    !zone_choice_candidates(state, ability).is_empty()
}

/// CR 608.2d: the objects the single zone choice of `ability` offers now.
pub(crate) fn zone_choice_candidates(
    state: &GameState,
    ability: &ResolvedAbility,
) -> Vec<ObjectId> {
    let Effect::ChooseFromZone {
        zone,
        additional_zones,
        zone_owner,
        filter,
        candidate_source,
        ..
    } = &ability.effect
    else {
        return Vec::new();
    };
    resolve_candidate_cards(
        state,
        ability,
        *zone,
        additional_zones,
        *zone_owner,
        filter.as_ref(),
        *candidate_source,
    )
    .unwrap_or_default()
}

/// CR 608.2d: Re-entry point for the `ChooseFromZoneOpponentChooser` handler —
/// the controller has picked which opponent makes the choice, so present the
/// standard `ChooseFromZoneChoice` prompt directly to that opponent. The
/// candidate pool is re-derived from live state (it cannot have changed while
/// paused — pauses do not pass priority — but re-deriving keeps a single
/// source of truth).
pub(crate) fn resolve_with_choosing_player(
    state: &mut GameState,
    ability: &ResolvedAbility,
    choosing_player: PlayerId,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    if matches!(
        &ability.effect,
        Effect::ChooseFromZone {
            chooser: ZoneChoiceChooser::Each(_),
            ..
        }
    ) {
        return Err(EffectError::InvalidParam(
            "a distributed zone choice requires its iteration".into(),
        ));
    }
    let (count, zone, additional_zones, zone_owner, filter, candidate_source, up_to, constraint) =
        match &ability.effect {
            Effect::ChooseFromZone {
                count,
                zone,
                additional_zones,
                zone_owner,
                filter,
                candidate_source,
                up_to,
                constraint,
                ..
            } => (
                *count as usize,
                *zone,
                additional_zones.clone(),
                *zone_owner,
                filter.clone(),
                *candidate_source,
                *up_to,
                constraint.clone(),
            ),
            _ => return Err(EffectError::MissingParam("ChooseFromZone".to_string())),
        };
    let cards = resolve_candidate_cards(
        state,
        ability,
        zone,
        &additional_zones,
        zone_owner,
        filter.as_ref(),
        candidate_source,
    )?;
    if matches!(
        &ability.effect,
        Effect::ChooseFromZone {
            reciprocal_role: Some(ReciprocalZoneChoiceRole::Consume),
            ..
        }
    ) {
        return present_bound_reciprocal_consumer(state, ability, cards, choosing_player, events);
    }
    // CR 801.5a (C3): the chooser half — the empty/clamp checks below then run
    // over the dual-gated pool.
    let cards =
        filter_candidates_to_chooser_range(state, ability.source_id, choosing_player, cards);
    // CR 608.2d: The pool can only have shrunk to empty if state changed while
    // paused (it cannot — see above), but fail closed identically to `resolve`.
    if cards.is_empty() || count == 0 {
        state.last_parent_target_missing_reason = Some(ParentTargetMissingReason::ChooseFromZone);
        events.push(GameEvent::EffectResolved {
            kind: EffectKind::ChooseFromZone,
            source_id: ability.source_id,
            subject: None,
        });
        return Ok(());
    }
    let clamped_count = count.min(cards.len());
    present_zone_choice(
        state,
        ability,
        cards,
        clamped_count,
        up_to,
        constraint,
        choosing_player,
        match &ability.effect {
            Effect::ChooseFromZone {
                reciprocal_role, ..
            } => *reciprocal_role,
            _ => None,
        },
        events,
    )
}

/// CR 601.2c: "target opponent chooses" pre-binds the chooser at announcement —
/// a `Player` target other than the controller occupies the chooser slot, so no
/// resolution-time opponent selection happens.
fn has_targeted_opponent(ability: &ResolvedAbility) -> bool {
    ability
        .targets
        .iter()
        .any(|t| matches!(t, TargetRef::Player(id) if *id != ability.controller))
}

/// Present or settle the already-bound reciprocal consumer. The active
/// continuation is the authority for its immediate optional tail, so this
/// validates that exact frame before exposing a prompt or completing an empty
/// choice.
pub(crate) fn present_bound_reciprocal_consumer(
    state: &mut GameState,
    ability: &ResolvedAbility,
    cards: Vec<ObjectId>,
    choosing_player: PlayerId,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    let (count, up_to, constraint) = match &ability.effect {
        Effect::ChooseFromZone {
            count,
            up_to,
            constraint,
            reciprocal_role: Some(ReciprocalZoneChoiceRole::Consume),
            ..
        } => (*count as usize, *up_to, constraint.clone()),
        _ => {
            return Err(EffectError::MissingParam(
                "expected bound reciprocal ChooseFromZone consumer".to_string(),
            ))
        }
    };
    super::validate_bound_reciprocal_consumer(state, ability, choosing_player)?;
    // CR 801.5a (C3): the chooser half — the empty check below then runs over
    // the dual-gated pool.
    let cards =
        filter_candidates_to_chooser_range(state, ability.source_id, choosing_player, cards);
    if cards.is_empty() || count == 0 {
        let ticket = super::reciprocal_no_candidate_ticket(state, choosing_player)?;
        return super::complete_reciprocal_consume_no_candidates(state, ticket, events);
    }
    let clamped_count = count.min(cards.len());
    present_zone_choice(
        state,
        ability,
        cards,
        clamped_count,
        up_to,
        constraint,
        choosing_player,
        Some(ReciprocalZoneChoiceRole::Consume),
        events,
    )
}

/// CR 608.2: Park the interactive `ChooseFromZoneChoice` prompt for
/// `choosing_player`, preserving the resolving trigger context for the parked
/// continuation (shared tail of `resolve` and `resolve_with_choosing_player`).
#[allow(clippy::too_many_arguments)]
/// CR 801.5a (C3): the chooser half of the dual-range zone-choice offer.
/// Every candidate pool in this file already carries the controller half
/// (CR 801.4/801.10) via the P2 filter core; the choosing player must also
/// choose within THEIR range. Applied at each prompt choke and at answer
/// validation, over the already-controller-gated pool. `None` snapshot ⟺
/// unlimited (transparent inside the helper).
fn filter_candidates_to_chooser_range(
    state: &GameState,
    source_id: ObjectId,
    choosing_player: PlayerId,
    cards: Vec<ObjectId>,
) -> Vec<ObjectId> {
    // CR 801.18: planar sources are exempt via `snapshot_for_source`.
    let Some(snapshot) = crate::game::range::snapshot_for_source(state, source_id) else {
        return cards;
    };
    cards
        .into_iter()
        .filter(|id| crate::game::range::object_in_range(state, snapshot, choosing_player, *id))
        .collect()
}

#[allow(clippy::too_many_arguments)]
fn present_zone_choice(
    state: &mut GameState,
    ability: &ResolvedAbility,
    cards: Vec<ObjectId>,
    clamped_count: usize,
    up_to: bool,
    constraint: Option<ChooseFromZoneConstraint>,
    choosing_player: PlayerId,
    reciprocal_role: Option<ReciprocalZoneChoiceRole>,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    // CR 608.2: An ability's resolution is a single ongoing process. This
    // interactive pause makes `stack::resolve_top` run to completion and
    // unconditionally clear the live, resolution-scoped trigger context; preserve
    // it here (this site runs inside `execute_effect`, before that clear) so an
    // `EventContextAmount` ("that many") sub_ability continuation resolves the
    // triggering event's amount after the pause (Amy Pond). The context belongs
    // to that continuation frame, and the `ChooseFromZoneChoice` handler consumes
    // it around the continuation drain. A standalone choice has no continuation
    // to resume and therefore no context to carry.
    let trigger_context = ResolvingTriggerContext::capture(state);
    if let Some(frame) = state.active_ability_continuation_frame_mut() {
        frame.choose_zone_trigger_context =
            trigger_context.or_else(|| frame.pending.trigger_context.clone());
    }

    state.set_waiting_for(WaitingFor::ChooseFromZoneChoice {
        prior_choices: Default::default(),
        player: choosing_player,
        cards,
        count: clamped_count,
        up_to,
        constraint,
        source_id: ability.source_id,
        reciprocal_role,
    });

    events.push(GameEvent::EffectResolved {
        kind: EffectKind::ChooseFromZone,
        source_id: ability.source_id,
        subject: None,
    });

    Ok(())
}

/// CR 608.2c + CR 105.1 / CR 205.2a / CR 122.1: Resolve an
/// `Effect::ForEachCategory` iteration ("for each color/card type, …"). Iterates
/// the category's members in printed order; per-member body is either pool exile
/// (Sanar) or battlefield counter placement (Call the Spirit Dragons).
pub fn resolve_for_each_category(
    state: &mut GameState,
    ability: &ResolvedAbility,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    let (category, action) = match &ability.effect {
        Effect::ForEachCategory {
            category, action, ..
        } => (*category, action),
        _ => return Err(EffectError::MissingParam("ForEachCategory".to_string())),
    };
    let pool = match action {
        ForEachCategoryAction::ExileFromPool { .. } => resolve_category_pool(state, ability),
        ForEachCategoryAction::PutCounter { target, .. } => {
            resolve_put_counter_pool(state, ability, target)
        }
    };
    super::publish_fresh_tracked_set(state, Vec::new());
    let member_filters = match action {
        ForEachCategoryAction::PutCounter { target, .. } => category
            .member_filters()
            .into_iter()
            .map(|member| TargetFilter::And {
                filters: vec![target.clone(), member],
            })
            .collect(),
        ForEachCategoryAction::ExileFromPool { .. } => category.member_filters(),
    };
    prompt_next_category_member(state, ability, &pool, member_filters, events)
}

/// Deprecated alias kept for call-site clarity during migration — dispatches to
/// [`resolve_for_each_category`].
pub fn resolve_for_each_category_put_counter(
    state: &mut GameState,
    ability: &ResolvedAbility,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    resolve_for_each_category(state, ability, events)
}

/// CR 608.2c: Park the next category member's `ChooseFromZoneChoice` prompt for
/// an `Effect::ForEachCategoryExile`. Members whose pool holds no matching card
/// are skipped (CR 608.2c — nothing to exile of that color/type). When no member
/// remains, emits the resolution event so the parked continuation runs. Drives
/// both the initial call from `resolve_for_each_category` and each resumed call
/// from `drain_active_per_category_zone_choice`.
fn prompt_next_category_member(
    state: &mut GameState,
    ability: &ResolvedAbility,
    pool: &[ObjectId],
    mut remaining_member_filters: Vec<TargetFilter>,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    let (zone, chooser, up_to, put_counter) = match &ability.effect {
        Effect::ForEachCategory {
            chooser,
            action: ForEachCategoryAction::ExileFromPool { zone, up_to },
            ..
        } => (*zone, *chooser, *up_to, None),
        Effect::ForEachCategory {
            chooser,
            action:
                ForEachCategoryAction::PutCounter {
                    counter_type,
                    count,
                    ..
                },
            ..
        } => (
            Zone::Battlefield,
            *chooser,
            false,
            Some((counter_type.clone(), count.clone())),
        ),
        _ => {
            return Err(EffectError::MissingParam(
                "ForEachCategoryIteration".to_string(),
            ))
        }
    };

    // Hoisted: `ForEachCategory` choosers (`Controller`/`Opponent`/
    // `OwningPlayer`) resolve infallibly, so binding the chooser once up front
    // cannot fail a walk the per-member resolution would have completed.
    let choosing_player = resolve_chooser(state, ability, chooser.into())?;
    while !remaining_member_filters.is_empty() {
        let member_filter = remaining_member_filters.remove(0);
        let cards = filter_category_pool(state, ability, pool, zone, &member_filter);
        // CR 801.5a (C3): the chooser half — the empty skip and the singleton
        // fast path below then run over the dual-gated pool.
        let cards =
            filter_candidates_to_chooser_range(state, ability.source_id, choosing_player, cards);
        if cards.is_empty() {
            continue;
        }

        if let Some((counter_type, count)) = put_counter.as_ref() {
            if cards.len() == 1 {
                let object_id = cards[0];
                let count_val =
                    crate::game::quantity::resolve_quantity_with_targets(state, count, ability)
                        .max(0) as u32;
                crate::game::effects::counters::apply_counter_addition(
                    state,
                    ability.controller,
                    object_id,
                    counter_type.clone(),
                    count_val,
                    events,
                );
                publish_tracked_set_unique(state, &[object_id]);
                continue;
            }
        }

        // CR 608.2d: "you may exile" → 0..=1 of that member; `up_to` is true.
        let count = 1usize;

        state.set_waiting_for(WaitingFor::ChooseFromZoneChoice {
            prior_choices: Default::default(),
            player: choosing_player,
            cards,
            count,
            up_to,
            constraint: None,
            source_id: ability.source_id,
            reciprocal_role: None,
        });
        state.push_per_category_zone_choice(
            crate::types::game_state::PendingPerCategoryZoneChoice {
                ability: Box::new(ability.clone()),
                pool: pool.to_vec(),
                remaining_member_filters,
            },
        );
        return Ok(());
    }

    // CR 608.2c: No member had an eligible card — emit the resolution event so
    // the parked continuation still runs.
    let kind = match &ability.effect {
        Effect::ForEachCategory {
            action: ForEachCategoryAction::PutCounter { .. },
            ..
        } => EffectKind::PutCounter,
        Effect::ForEachCategory { .. } => EffectKind::ChooseFromZone,
        _ => EffectKind::ChooseFromZone,
    };
    events.push(GameEvent::EffectResolved {
        kind,
        source_id: ability.source_id,
        subject: None,
    });
    Ok(())
}

/// CR 608.2c: Resume an `Effect::ForEachCategoryExile` iteration after the
/// current member's pick resolves. Exiles the chosen card and extends the
/// chain's "cards exiled this way" tracked set (started empty by
/// `resolve_for_each_category`), then prompts the next member. Mirrors
/// `drain_active_per_player_zone_choice`.
pub(crate) fn drain_active_per_category_zone_choice(
    state: &mut GameState,
    chosen: &[ObjectId],
    events: &mut Vec<GameEvent>,
) -> crate::game::zone_pipeline::BatchMoveResult {
    let Some(pending) = state
        .take_active_per_category_zone_choice()
        .expect("per-category zone-choice drain may consume only its active frame")
    else {
        return crate::game::zone_pipeline::BatchMoveResult::Done;
    };
    let crate::types::game_state::PendingPerCategoryZoneChoice {
        ability,
        pool,
        remaining_member_filters,
    } = pending;

    if matches!(
        &ability.effect,
        Effect::ForEachCategory {
            action: ForEachCategoryAction::ExileFromPool { .. },
            ..
        }
    ) {
        // CR 607.2a + CR 601.3: A per-category exile is an ordinary
        // linked-exile producer. When a LATER instruction of the same source or
        // chain consumes "the exiled cards" (`TargetFilter::ExiledBySource` and
        // the rest of `LINKED_EXILE_CONSUMER_TAGS`), these picks must be
        // recorded as exiled WITH the source, exactly as the general
        // `ChangeZone`/`ChangeZoneAll` exile path already does via the same
        // `should_track_exiled_by_source` authority. Without the link the
        // consumer resolves against an empty ledger: Portent of Calamity's
        // printed "You may cast a spell from among the exiled cards" found no
        // batch and silently never presented its cast window.
        //
        // Routed through the shared predicate rather than an unconditional
        // link so unrelated per-category exiles (no linked-exile consumer
        // anywhere on the source or in the resolving chain) keep contributing
        // nothing to the source's exile pile — the same containment
        // `change_zone` relies on.
        let track_exiled_by_source = crate::game::exile_links::should_track_exiled_by_source(
            state,
            ability.source_id,
            &ability,
        );
        // CR 701.13a + CR 614.1 + CR 616.1: Each chosen card's exile is an
        // effect-owned zone-change event. Keep the tracked-set extension and
        // next-member prompt on the batch tail so neither can run before a
        // replacement choice settles the exile.
        let requests = chosen
            .iter()
            .map(|&card_id| {
                let request = crate::game::zone_pipeline::ZoneMoveRequest::effect(
                    card_id,
                    Zone::Exile,
                    ability.source_id,
                );
                if track_exiled_by_source {
                    request.track_exiled_by_source()
                } else {
                    request
                }
            })
            .collect();
        return crate::game::zone_pipeline::move_objects_simultaneously_then(
            state,
            requests,
            Some(
                crate::types::game_state::BatchCompletion::ForEachCategoryExileComplete {
                    ability,
                    pool,
                    remaining_member_filters,
                    chosen: chosen.to_vec(),
                },
            ),
            events,
        );
    }

    if let Effect::ForEachCategory {
        action:
            ForEachCategoryAction::PutCounter {
                counter_type,
                count,
                ..
            },
        ..
    } = &ability.effect
    {
        let count_val = crate::game::quantity::resolve_quantity_with_targets(state, count, &ability)
            .max(0) as u32;
        for &card_id in chosen {
            crate::game::effects::counters::apply_counter_addition(
                state,
                ability.controller,
                card_id,
                counter_type.clone(),
                count_val,
                events,
            );
        }
        if !chosen.is_empty() {
            publish_tracked_set_unique(state, chosen);
        }
    }

    let _ = prompt_next_category_member(state, &ability, &pool, remaining_member_filters, events);
    crate::game::zone_pipeline::BatchMoveResult::Done
}

/// CR 608.2c: Complete one settled `ForEachCategoryExile` member. The typed
/// batch tail owns both the tracked-set extension and the next-member prompt so
/// a CR 616.1 replacement choice resolves before the iteration advances.
pub(crate) fn complete_per_category_exile(
    state: &mut GameState,
    ability: Box<ResolvedAbility>,
    pool: Vec<ObjectId>,
    remaining_member_filters: Vec<TargetFilter>,
    chosen: Vec<ObjectId>,
    events: &mut Vec<GameEvent>,
) {
    if !chosen.is_empty() {
        super::publish_tracked_set_with_causes(
            state,
            chosen
                .iter()
                .map(|&id| (id, Some(crate::types::ability::ThisWayCause::Exiled)))
                .collect(),
        );
    }
    let _ = prompt_next_category_member(state, &ability, &pool, remaining_member_filters, events);
}

fn publish_tracked_set_unique(state: &mut GameState, ids: &[ObjectId]) {
    let unique: Vec<ObjectId> = ids
        .iter()
        .copied()
        .filter(|id| {
            state
                .chain_tracked_set_id
                .and_then(|set_id| state.tracked_object_sets.get(&set_id))
                .is_none_or(|set| !set.contains(id))
        })
        .collect();
    if !unique.is_empty() {
        super::publish_tracked_set(state, unique);
    }
}

fn resolve_put_counter_pool(
    state: &GameState,
    ability: &ResolvedAbility,
    target: &TargetFilter,
) -> Vec<ObjectId> {
    let filter_ctx = FilterContext::from_ability(ability);
    crate::game::targeting::zone_object_ids(state, Zone::Battlefield)
        .into_iter()
        .filter(|id| matches_target_filter(state, *id, target, &filter_ctx))
        .collect()
}

/// CR 608.2c: Snapshot the revealed/exiled pool for a `ForEachCategoryExile`
/// iteration. Priority mirrors `resolve_candidate_cards`: the chain's tracked
/// set, then the latest published tracked set, then explicit object targets.
/// Captured ONCE at iteration start so per-member filtering reads a stable pool.
fn resolve_category_pool(state: &GameState, ability: &ResolvedAbility) -> Vec<ObjectId> {
    chain_tracked_set_cards(state, ability)
        .or_else(|| {
            crate::game::targeting::latest_tracked_set_id(state)
                .and_then(|id| state.tracked_object_sets.get(&id).cloned())
        })
        // CR 701.20b + CR 608.2c: Reveal-only Dig / RevealTop may leave the
        // revealed pile only in `last_revealed_ids` when no TrackedSet consumer
        // forced publication (Portent of Calamity: Dig → ForEachCategory →
        // LastRevealed rest-move). Prefer the live reveal window over an empty
        // ability-target fallback.
        .or_else(|| (!state.last_revealed_ids.is_empty()).then(|| state.last_revealed_ids.clone()))
        .unwrap_or_else(|| {
            ability
                .targets
                .iter()
                .filter_map(|t| match t {
                    TargetRef::Object(id) => Some(*id),
                    _ => None,
                })
                .collect()
        })
}

/// CR 608.2c + CR 105.1 / CR 205.2a: Candidate cards for one category member —
/// the iteration's pool snapshot restricted to cards matching `member_filter`
/// (the bound color/type) AND still in `zone` (a card already exiled by an
/// earlier member has left `zone` and cannot be re-exiled).
fn filter_category_pool(
    state: &GameState,
    ability: &ResolvedAbility,
    pool: &[ObjectId],
    zone: Zone,
    member_filter: &TargetFilter,
) -> Vec<ObjectId> {
    let filter_ctx = FilterContext::from_ability(ability);
    // CR 607.2a: a pile filter's direct `ExiledBySource` membership reads the link store once for this scan, not per candidate.
    let pile = scan_linked_pile(state, member_filter, &filter_ctx);
    let filter_ctx = filter_ctx.scoped_to(&pile);
    pool.iter()
        .copied()
        .filter(|id| state.objects.get(id).is_some_and(|obj| obj.zone == zone))
        .filter(|id| matches_target_filter(state, *id, member_filter, &filter_ctx))
        .collect()
}

/// CR 608.2d (override) + CR 701.9b (analogous): Resolve a random
/// `Effect::ChooseFromZone` in place ("choose one of them at random" — River
/// Song's Diary). Picks `count` distinct cards uniformly via the seeded RNG and
/// sets them as the resolving ability's `targets`, so the chain propagates them
/// to the sub-ability (`CastFromZone { target: ParentTarget }`) via
/// `apply_parent_chain_context` exactly as the interactive answer handler sets
/// `cont.chain.targets`. No interactive `WaitingFor::ChooseFromZoneChoice` is
/// raised. Returns `true` when this was a random `ChooseFromZone` (and was
/// resolved, including the do-nothing empty-pool case per CR 609.3); `false`
/// otherwise. Emits `EffectResolved` itself when it resolves.
pub(crate) fn resolve_random_in_chain(
    state: &mut GameState,
    ability: &mut ResolvedAbility,
    events: &mut Vec<GameEvent>,
) -> bool {
    let (count, zone, additional_zones, zone_owner, filter, candidate_source) =
        match &ability.effect {
            Effect::ChooseFromZone {
                count,
                zone,
                additional_zones,
                zone_owner,
                filter,
                candidate_source,
                selection,
                ..
            } if selection.is_random() => (
                *count as usize,
                *zone,
                additional_zones.clone(),
                *zone_owner,
                filter.clone(),
                *candidate_source,
            ),
            _ => return false,
        };

    // A gather role is honored only on the random single-owner `Direct` pick
    // below. On any other random shape it fails closed before any draw: the
    // pool counts as empty, published by role exactly as an empty pool is, so
    // an opening leg still opens its instruction's (empty) set and the
    // instruction's action never reads an earlier instruction's set.
    let gather_role = gather_role_of(&ability.effect);
    if gather_role.is_some() && !random_pick_gathers(&ability.effect) {
        state.last_parent_target_missing_reason = Some(ParentTargetMissingReason::ChooseFromZone);
        publish_gathered_pick(state, gather_role, Vec::new());
        events.push(GameEvent::EffectResolved {
            kind: EffectKind::ChooseFromZone,
            source_id: ability.source_id,
            subject: None,
        });
        return true;
    }

    // CR 404.1 + CR 608.2c: a per-player random pick ("exile a card at random
    // from each opponent's graveyard" — Kefka, Dancing Mad) selects `count`
    // cards from EACH iterated player's own pool. No player chooses, so there
    // is no order to ask for and nothing to park; the picks are published as
    // this chain's fresh tracked set, exactly as the interactive per-player
    // iteration accumulates them, for the `ChangeZoneAll { TrackedSet }` after
    // it.
    if let ZoneOwner::Each(scope) = zone_owner {
        let mut picked = Vec::new();
        // A refused shape (`PerPlayerSpec::of` refuses every `LibraryTop`
        // pick) fails closed before any draw: every pool counts as empty, the
        // same outcome as this branch's all-pools-empty case.
        if let Ok(spec) = PerPlayerSpec::of(ability) {
            for player in per_player_iteration_population(
                state,
                ability,
                scope,
                None,
                topology::SeatAdmission::Living,
            ) {
                let pool = spec.pool(state, ability, player, None);
                let clamped = count.min(pool.len());
                picked.extend(
                    pool.choose_multiple(state.rng.draw(RandomDraw::Outcome), clamped)
                        .copied(),
                );
            }
        }
        super::publish_fresh_tracked_set(state, picked.clone());
        ability.targets = picked.iter().map(|&id| TargetRef::Object(id)).collect();
        ability.declared_player_target_slots.clear();
        events.push(GameEvent::EffectResolved {
            kind: EffectKind::ChooseFromZone,
            source_id: ability.source_id,
            subject: None,
        });
        return true;
    }

    let cards = resolve_candidate_cards(
        state,
        ability,
        zone,
        &additional_zones,
        zone_owner,
        filter.as_ref(),
        candidate_source,
    )
    .unwrap_or_default();

    // CR 609.3: An empty pool (or count 0) does nothing; the chain then skips
    // any continuation that depends on the missing pick. CR 608.2b: a pool
    // whose owner can't be determined (the subject became an illegal target)
    // is empty too. An opening gather leg still opens its instruction's set.
    if cards.is_empty() || count == 0 {
        state.last_parent_target_missing_reason = Some(ParentTargetMissingReason::ChooseFromZone);
        publish_gathered_pick(state, gather_role, Vec::new());
        events.push(GameEvent::EffectResolved {
            kind: EffectKind::ChooseFromZone,
            source_id: ability.source_id,
            subject: None,
        });
        return true;
    }

    // CR 608.2d (override): the game selects `count` distinct cards at random.
    let clamped = count.min(cards.len());
    let picked: Vec<ObjectId> = cards
        .choose_multiple(state.rng.draw(RandomDraw::Outcome), clamped)
        .copied()
        .collect();
    ability.set_unpinned_targets(picked.iter().map(|&id| TargetRef::Object(id)).collect());
    publish_gathered_pick(state, gather_role, picked);

    events.push(GameEvent::EffectResolved {
        kind: EffectKind::ChooseFromZone,
        source_id: ability.source_id,
        subject: None,
    });
    true
}

/// The per-iteration prompt parameters of a per-player `ChooseFromZone`.
struct PerPlayerSpec {
    zone_owner: ZoneOwner,
    count: usize,
    zone: Zone,
    additional_zones: Vec<Zone>,
    filter: Option<TargetFilter>,
    chooser: ZoneChoiceChooser,
    up_to: bool,
    constraint: Option<ChooseFromZoneConstraint>,
    candidate_source: ZoneChoiceCandidateSource,
}

pub(crate) fn validate_choice_result_declaration(
    ability: &ResolvedAbility,
) -> Result<(), EffectError> {
    let collects_choice_result = matches!(
        ability.effect,
        Effect::ChooseFromZone {
            chooser: ZoneChoiceChooser::Each(_),
            zone: Zone::Library,
            candidate_source: ZoneChoiceCandidateSource::Tracked,
            ..
        }
    );
    if collects_choice_result
        != matches!(
            ability.declares_return_result,
            Some(InstructionResultDeclaration::Choice { .. })
        )
    {
        return Err(EffectError::InvalidParam(
            "invalid choice-result collector declaration".into(),
        ));
    }
    Ok(())
}

impl PerPlayerSpec {
    fn of(ability: &ResolvedAbility) -> Result<Self, EffectError> {
        validate_distributed_choice(&ability.effect)?;
        match &ability.effect {
            Effect::ChooseFromZone {
                zone_owner,
                count,
                zone,
                additional_zones,
                filter,
                chooser,
                up_to,
                constraint,
                candidate_source,
                ..
            } => {
                // A `LibraryTop` pool is one owner's library, never a
                // per-player iteration's, so the shape fails closed here.
                if *candidate_source == ZoneChoiceCandidateSource::LibraryTop {
                    return Err(EffectError::MissingParam(
                        "ChooseFromZone LibraryTop reads a single owner's library".to_string(),
                    ));
                }
                validate_choice_result_declaration(ability)?;
                Ok(Self {
                    zone_owner: *zone_owner,
                    count: *count as usize,
                    zone: *zone,
                    additional_zones: additional_zones.clone(),
                    filter: filter.clone(),
                    chooser: *chooser,
                    up_to: *up_to,
                    constraint: constraint.clone(),
                    candidate_source: *candidate_source,
                })
            }
            _ => Err(EffectError::MissingParam("ChooseFromZone".to_string())),
        }
    }

    fn shares_pool(&self) -> bool {
        matches!(self.chooser, ZoneChoiceChooser::Each(_))
            && matches!(
                self.zone_owner,
                ZoneOwner::Controller | ZoneOwner::AllOwners
            )
    }

    /// CR 800.4g: a pending shared-pool choice still belongs to its departed
    /// seat when the instruction starts with the next opponent.
    fn retains_departed_slot(&self, ability: &ResolvedAbility) -> bool {
        self.shares_pool() && ability.starting_with == Some(TurnOrderAnchor::NEXT_OPPONENT)
    }

    /// CR 608.2d: an instruction requiring distinct picks excludes all objects
    /// already named by preceding choosers.
    fn reduced_pool(
        &self,
        state: &GameState,
        ability: &ResolvedAbility,
        owner: PlayerId,
        iteration: PerPlayerIteration<'_>,
    ) -> Vec<ObjectId> {
        if let Some(result) = iteration.choice_result {
            let library = state.library_of(ability.controller);
            let candidates = result
                .cohort
                .iter()
                .filter(|reference| {
                    reference.is_current(state)
                        && library.contains(&reference.object_id)
                        && !result.chosen.contains(reference)
                })
                .map(|reference| reference.object_id)
                .collect();
            // CR 608.2c: "that player" is the iterated player, as in `pool`.
            return retain_matching_candidates(
                state,
                &ability.scoped_to_player(owner),
                candidates,
                self.filter.as_ref(),
            );
        }
        let mut cards = self.pool(state, ability, owner, iteration.tracked_pool);
        if matches!(self.chooser, ZoneChoiceChooser::Each(choice)
            if choice.repetition() == ChoiceRepetition::Distinct)
        {
            cards.retain(|id| !iteration.prior_choices.contains_object(*id));
        }
        cards
    }

    /// `tracked_pool` is the iteration's pinned `Tracked` set
    /// ([`PendingPerPlayerZoneChoice::tracked_pool`]); `None` reads the pool's
    /// provenance live.
    fn pool(
        &self,
        state: &GameState,
        ability: &ResolvedAbility,
        owner: PlayerId,
        tracked_pool: Option<TrackedSetId>,
    ) -> Vec<ObjectId> {
        if self.count == 0 {
            return Vec::new();
        }
        // CR 608.2c: within one iterated player's pool, "that player" is that player:
        // the pool's filter, and any population it ranks against ("a creature with the
        // greatest power among creatures that player controls" — Highcliff Felidar),
        // reads `ControllerRef::ScopedPlayer` as `owner`. "You" stays the controller
        // (CR 109.5).
        let reader = ability.scoped_to_player(owner);
        let ability = &reader;
        if self.zone_owner == ZoneOwner::AllOwners && self.zone == Zone::Battlefield {
            return retain_matching_candidates(
                state,
                ability,
                crate::game::targeting::zone_object_ids(state, Zone::Battlefield),
                self.filter.as_ref(),
            );
        }
        let pool_owner = if self.shares_pool() && self.zone_owner == ZoneOwner::Controller {
            resolve_zone_owner(state, ability, ZoneOwner::Controller)
                .expect("the resolving ability always supplies its controller")
        } else {
            owner
        };
        let cards = collect_player_zone_cards(
            state,
            ability,
            pool_owner,
            self.zone,
            &self.additional_zones,
            self.filter.as_ref(),
        );
        // CR 608.2c + CR 608.2d: a source-bound pool names a set of objects;
        // each player's pick is the part of that set in their own zone(s).
        // `Direct` and `Legacy` read each player's zone(s) (CR 101.4).
        // CR 608.2c: a pinned `Tracked` pool reads the set the instruction
        // named, not the chain set this iteration's own picks have rebound.
        // CR 608.2c (D7): the pinned id is carried across this iteration's own
        // rebinding, E3: raw members, equal for every player.
        let bound = match (self.candidate_source, tracked_pool) {
            (ZoneChoiceCandidateSource::Tracked, Some(set_id)) => Some(
                state
                    .tracked_object_sets
                    .get(&set_id)
                    .cloned()
                    .unwrap_or_default(),
            ),
            _ => source_bound_candidates(
                state,
                ability,
                self.zone,
                &self.additional_zones,
                self.filter.as_ref(),
                self.candidate_source,
            ),
        };
        match bound {
            Some(bound) => cards.into_iter().filter(|id| bound.contains(id)).collect(),
            None => cards,
        }
    }
}

/// CR 101.4 + CR 101.4c: The single player who orders a per-player iteration's
/// choices, if one player makes every choice.
fn per_player_order_chooser(
    ability: &ResolvedAbility,
    chooser: ZoneChoiceChooser,
) -> Option<PlayerId> {
    match chooser {
        // CR 101.4c: one player making several choices chooses their order.
        ZoneChoiceChooser::Controller => Some(ability.controller),
        // CR 101.4: each iterated player makes their own choice, so different
        // players choose, in APNAP order.
        ZoneChoiceChooser::OwningPlayer | ZoneChoiceChooser::Each(_) => None,
        // A single resolved opponent also makes every choice, but electing and
        // latching that opponent across the iteration (and replacing one who
        // leaves, CR 800.4g) is not modelled; the APNAP walk is kept until it is.
        ZoneChoiceChooser::Opponent => None,
        // A single-pool reciprocal consumer, never a per-player population.
        ZoneChoiceChooser::ImmediatePriorSelectedCardOwner { .. } => None,
        // No per-player producer announces a player for its choice.
        ZoneChoiceChooser::DeclaredPlayer { .. } => None,
    }
}

const PER_PLAYER_PARK_REFUSED: &str = "per-player zone choice outside its resolution carrier";

enum NextPool {
    Complete,
    Choose(PlayerId),
    Elect {
        maker: PlayerId,
        candidates: Vec<PlayerId>,
    },
}

#[derive(Clone, Copy)]
struct PerPlayerIteration<'a> {
    remaining: &'a [PlayerId],
    deferred_substitutes: &'a BTreeMap<PlayerId, Option<PlayerId>>,
    tracked_pool: Option<TrackedSetId>,
    choice_result: Option<&'a PendingChoiceResult>,
    prior_choices: &'a PublicZoneChoices,
}

impl<'a> From<&'a PendingPerPlayerZoneChoice> for PerPlayerIteration<'a> {
    fn from(frame: &'a PendingPerPlayerZoneChoice) -> Self {
        Self {
            remaining: &frame.remaining_players,
            deferred_substitutes: &frame.deferred_substitutes,
            tracked_pool: frame.tracked_pool,
            choice_result: frame.choice_result.as_ref(),
            prior_choices: &frame.prior_choices,
        }
    }
}

fn next_pool(
    state: &GameState,
    ability: &ResolvedAbility,
    spec: &PerPlayerSpec,
    iteration: PerPlayerIteration<'_>,
) -> NextPool {
    let deferred_substitutes = iteration.deferred_substitutes;
    let mut eligible: Vec<_> = iteration
        .remaining
        .iter()
        .copied()
        .filter(|&player| {
            (players::is_alive(state, player) || deferred_substitutes.contains_key(&player))
                && !spec
                    .reduced_pool(state, ability, player, iteration)
                    .is_empty()
        })
        .collect();
    let Some(&first) = eligible.first() else {
        return NextPool::Complete;
    };
    // CR 800.4g: a deferred seat gets its own substitute flow at its slot.
    if deferred_substitutes.contains_key(&first) {
        return NextPool::Choose(first);
    }
    let maker = if matches!(spec.chooser, ZoneChoiceChooser::Each(_)) {
        // CR 805.6: the first unfinished side orders its own eligible members.
        // Its representative may already have made their personal choice.
        if !topology::side_takes_shared_turn(state, first) {
            return NextPool::Choose(first);
        }
        let members = topology::team_members(state, first);
        eligible.retain(|id| members.contains(id) && !deferred_substitutes.contains_key(id));
        topology::normalize_shared_turn_recipient(state, first)
    } else if let Some(maker) = per_player_order_chooser(ability, spec.chooser) {
        // CR 800.4h: replace a departed maker of the rule-required order choice.
        if players::is_alive(state, maker) {
            maker
        } else {
            players::next_player_in_turn_order(state, maker)
        }
    } else {
        return NextPool::Choose(first);
    };
    if eligible.len() == 1 {
        NextPool::Choose(first)
    } else {
        NextPool::Elect {
            maker,
            candidates: eligible,
        }
    }
}

/// CR 608.2 + CR 605.3b + CR 605.4a: A per-player iteration is part of a
/// resolving spell or ability, so it may park only while a resolution carrier
/// is installed, and never inside an inline mana subresolution (mana abilities
/// resolve immediately and cannot pause for a choice). Refuses — before any
/// state change, and reported on the error channel — otherwise.
fn admit_per_player_park(state: &GameState, ability: &ResolvedAbility) -> Result<(), EffectError> {
    let refusal = if state.resolving_stack_entry.is_none() {
        Some("no resolution carrier is installed")
    } else if state.mana_subresolution_depth > 0
        || state.active_accepted_triggered_mana_node.is_some()
    {
        Some("an inline mana subresolution is executing")
    } else {
        None
    };
    let Some(reason) = refusal else {
        return Ok(());
    };
    tracing::error!(
        source = ?ability.source_id,
        controller = ?ability.controller,
        reason,
        "{PER_PLAYER_PARK_REFUSED}"
    );
    Err(EffectError::InvalidParam(format!(
        "{PER_PLAYER_PARK_REFUSED}: {reason}"
    )))
}

/// The resumable position of a per-player iteration between prompts.
struct PerPlayerCursor {
    prior_choices: PublicZoneChoices,
    completed_players: Vec<PlayerId>,
    deferred_substitutes: BTreeMap<PlayerId, Option<PlayerId>>,
    /// Players not yet chosen for (never including `current`).
    remaining: Vec<PlayerId>,
    /// The player whose pool choice is pending; `None` while the order is.
    current: Option<PlayerId>,
    /// CR 800.4g: the player elected to make the pending pool choice only.
    nominee: Option<PlayerId>,
    accumulated: bool,
    /// CR 608.2c: the pinned `Tracked` pool set, if any.
    tracked_pool: Option<TrackedSetId>,
    choice_result: Option<PendingChoiceResult>,
}

impl PerPlayerCursor {
    fn iteration(&self) -> PerPlayerIteration<'_> {
        PerPlayerIteration {
            remaining: &self.remaining,
            deferred_substitutes: &self.deferred_substitutes,
            tracked_pool: self.tracked_pool,
            choice_result: self.choice_result.as_ref(),
            prior_choices: &self.prior_choices,
        }
    }

    fn of(frame: PendingPerPlayerZoneChoice) -> (Box<ResolvedAbility>, Self) {
        let PendingPerPlayerZoneChoice {
            prior_choices,
            mut completed_players,
            deferred_substitutes,
            ability,
            remaining_players,
            accumulated,
            current,
            nominee,
            tracked_pool,
            choice_result,
        } = frame;
        // Older snapshots only recorded who gave the public answer. A player
        // who still has a pending slot could only have answered as a substitute.
        if completed_players.is_empty() {
            for player in prior_choices.answering_players() {
                if current != Some(player)
                    && !remaining_players.contains(&player)
                    && !completed_players.contains(&player)
                {
                    completed_players.push(player);
                }
            }
        }
        (
            ability,
            Self {
                prior_choices,
                completed_players,
                deferred_substitutes,
                remaining: remaining_players,
                current,
                nominee,
                accumulated,
                tracked_pool,
                choice_result,
            },
        )
    }

    /// CR 101.1 + CR 805.6: a personal anchor requires its named player to
    /// choose first. A side anchor lets the team order its own choices.
    fn select_personal_anchor(
        &mut self,
        state: &GameState,
        ability: &ResolvedAbility,
        anchor: Option<players::ResolvedTurnOrderAnchor>,
    ) -> Result<(), EffectError> {
        let Some(players::ResolvedTurnOrderAnchor::Personal(first)) = anchor else {
            return Ok(());
        };
        if self.current.is_none()
            && self.remaining.contains(&first)
            && !PerPlayerSpec::of(ability)?
                .reduced_pool(state, ability, first, self.iteration())
                .is_empty()
        {
            self.remaining.retain(|&player| player != first);
            self.current = Some(first);
        }
        Ok(())
    }

    fn park(mut self, ability: &ResolvedAbility) -> PendingPerPlayerZoneChoice {
        // A legacy history can identify the substitute without identifying
        // the seat they answered for. Keep that history in the legacy format
        // if we cannot account for all its answers.
        if self.completed_players.len() != self.prior_choices.answering_players().count() {
            self.completed_players.clear();
        }
        PendingPerPlayerZoneChoice {
            prior_choices: self.prior_choices,
            completed_players: self.completed_players,
            deferred_substitutes: self.deferred_substitutes,
            ability: Box::new(ability.clone()),
            remaining_players: self.remaining,
            accumulated: self.accumulated,
            current: self.current,
            nominee: self.nominee,
            tracked_pool: self.tracked_pool,
            choice_result: self.choice_result,
        }
    }
}

/// CR 101.4 + CR 101.4c + CR 608.2c + CR 800.4g + CR 800.4h: Advance a
/// `ChooseFromZone { zone_owner: Each(_) }` iteration to its next choice.
///
/// * A pending pool choice (`current`) resumes with a non-empty pool if
///   its owner is still in the game or their slot requires a substitute.
///   An empty pool skips the choice and any nominee bound to it (CR 608.2d).
/// * With no pending pool, living seats and deferred substitute slots with an
///   eligible pool can act. When one player makes every choice and two or more are
///   eligible, that player chooses whose selection to make next (CR 101.4c).
///   The order is a rule-required choice: if its maker has left, the next
///   player in turn order makes it (CR 800.4h). For distributed choices, the
///   earliest eligible side acts next. Its representative orders multiple
///   eligible teammates under CR 805.6. A sole eligible member proceeds directly.
/// * For a required substitute, the object's controller (or the next player
///   when that controller has left) elects a player for that choice
///   (CR 800.4g + CR 800.4h). The designation expires with the choice.
/// * With no eligible player left the iteration is disposed and the parked
///   `pending_continuation` then runs.
fn advance_per_player_iteration(
    state: &mut GameState,
    ability: &ResolvedAbility,
    cursor: PerPlayerCursor,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    let spec = PerPlayerSpec::of(ability)?;
    // CR 608.2 + CR 605.3b + CR 605.4a: admission precedes every outcome —
    // including the empty-pool disposal, which publishes a fresh tracked set
    // and reports completion — so an inadmissible choice changes nothing.
    admit_per_player_park(state, ability)?;
    let PerPlayerCursor {
        prior_choices,
        completed_players,
        mut deferred_substitutes,
        mut remaining,
        mut current,
        mut nominee,
        accumulated,
        tracked_pool,
        choice_result,
    } = cursor;
    // CR 800.4a + CR 800.4g: skip departed seats unless their outstanding
    // choice was deferred when the order was rebuilt.
    remaining.retain(|&player| {
        players::is_alive(state, player) || deferred_substitutes.contains_key(&player)
    });
    let iteration = PerPlayerIteration {
        remaining: &remaining,
        deferred_substitutes: &deferred_substitutes,
        tracked_pool,
        choice_result: choice_result.as_ref(),
        prior_choices: &prior_choices,
    };
    if let Some(owner) = current {
        if (!players::is_alive(state, owner) && !spec.retains_departed_slot(ability))
            || spec
                .reduced_pool(state, ability, owner, iteration)
                .is_empty()
        {
            current = None;
        }
    }

    let owner = match current {
        Some(owner) => owner,
        None => {
            let next = next_pool(state, ability, &spec, iteration);
            match next {
                NextPool::Complete => {
                    return finish_per_player_iteration(
                        state,
                        ability,
                        accumulated,
                        choice_result,
                        events,
                    );
                }
                NextPool::Choose(first) => {
                    remaining.retain(|&player| player != first);
                    nominee = deferred_substitutes.remove(&first).flatten();
                    first
                }
                NextPool::Elect { maker, candidates } => {
                    capture_per_player_trigger_context(state);
                    state.set_waiting_for(WaitingFor::ChooseFromZoneOpponentChooser {
                        prior_choices: prior_choices.clone(),
                        player: maker,
                        candidates,
                        ability: Box::new(ability.clone()),
                        purpose: ZoneOpponentChooserPurpose::PerPlayerChoiceOrder,
                        outside_game_subset: None,
                        suspended_vote: None,
                        suspended_auction: None,
                    });
                    state.push_per_player_zone_choice(
                        PerPlayerCursor {
                            prior_choices,
                            completed_players,
                            deferred_substitutes,
                            remaining,
                            current: None,
                            nominee: None,
                            accumulated,
                            tracked_pool,
                            choice_result,
                        }
                        .park(ability),
                    );
                    return Ok(());
                }
            }
        }
    };

    // CR 101.4 + CR 608.2c: For "for each player, choose ...", the spell's
    // controller is the chooser regardless of whose zone is scanned (Breach the
    // Multiverse). `Chooser::Opponent` would route to an opponent; honor it.
    // `Chooser::OwningPlayer` binds the choice to THIS iteration's owner — each
    // player picks from their own (hidden) zone (Kozilek, the Broken Reality).
    let base_maker = match spec.chooser {
        ZoneChoiceChooser::OwningPlayer | ZoneChoiceChooser::Each(_) => owner,
        _ => resolve_chooser(state, ability, spec.chooser)?,
    };
    let maker = match spec.chooser {
        // CR 800.4g: a living nominee keeps the answered designation for
        // this choice even if control of the object changes.
        ZoneChoiceChooser::Each(_) if !players::is_alive(state, base_maker) => {
            nominee.filter(|&player| players::is_alive(state, player))
        }
        // CR 800.4g: substitution for a departed maker is modelled only for the
        // controller chooser by older shapes. A live base maker always
        // makes the pick.
        ZoneChoiceChooser::Controller if !players::is_alive(state, base_maker) => {
            nominee.filter(|&player| players::is_alive(state, player))
        }
        ZoneChoiceChooser::Controller => Some(base_maker),
        // The earlier pool check skips a departed player's personal zone.
        ZoneChoiceChooser::OwningPlayer | ZoneChoiceChooser::Each(_) => Some(base_maker),
        // An elected opponent's lifetime and replacement (the controller elects
        // a substitute, CR 800.4g) are not modelled: the resolved opponent keeps
        // making every pick, as before.
        ZoneChoiceChooser::Opponent => Some(base_maker),
        // A single-pool reciprocal consumer, never a per-player population.
        ZoneChoiceChooser::ImmediatePriorSelectedCardOwner { .. } => Some(base_maker),
        ZoneChoiceChooser::DeclaredPlayer { .. } => Some(base_maker),
    };
    let cursor = PerPlayerCursor {
        prior_choices,
        completed_players,
        deferred_substitutes,
        remaining,
        current: Some(owner),
        nominee: maker.and(nominee),
        accumulated,
        tracked_pool,
        choice_result,
    };
    capture_per_player_trigger_context(state);
    match maker {
        Some(maker) => {
            let cards = spec.reduced_pool(state, ability, owner, cursor.iteration());
            // CR 801.5a (C3): the chooser half over this seat's pool. A pool
            // the chooser half empties skips the seat exactly like an empty
            // pool (CR 101.3 — nothing to do), via the same re-advance.
            let cards = filter_candidates_to_chooser_range(state, ability.source_id, maker, cards);
            if cards.is_empty() {
                return advance_per_player_iteration(
                    state,
                    ability,
                    PerPlayerCursor {
                        current: None,
                        ..cursor
                    },
                    events,
                );
            }
            state.set_waiting_for(WaitingFor::ChooseFromZoneChoice {
                prior_choices: cursor.prior_choices.clone(),
                player: maker,
                count: spec.count.min(cards.len()),
                cards,
                up_to: spec.up_to,
                constraint: spec.constraint.clone(),
                source_id: ability.source_id,
                reciprocal_role: None,
            });
        }
        None => {
            // CR 800.4g + CR 800.4h: the object requires this pick of a player
            // who has left; the controller of the object (live, or last-known
            // once it has left the stack) — or, when that player has left, the
            // next player in turn order after them — elects another player to
            // make it. The pending pool (`current`) is carried through the
            // election unchanged.
            let election = per_player_substitute_election(state, &spec, owner)?;
            if election.candidates.is_empty() {
                return advance_per_player_iteration(
                    state,
                    ability,
                    PerPlayerCursor {
                        current: None,
                        ..cursor
                    },
                    events,
                );
            }
            state.set_waiting_for(WaitingFor::ChooseFromZoneOpponentChooser {
                prior_choices: cursor.prior_choices.clone(),
                player: election.elector,
                candidates: election.candidates,
                ability: Box::new(ability.clone()),
                purpose: ZoneOpponentChooserPurpose::SubstituteChooser,
                outside_game_subset: None,
                suspended_vote: None,
                suspended_auction: None,
            });
        }
    }
    state.push_per_player_zone_choice(cursor.park(ability));
    Ok(())
}

/// CR 608.2: The per-player frame is inserted above the continuation that runs
/// after every player has chosen. Capture the live trigger context while that
/// continuation still owns the top, before parking this child frame (Amy
/// Pond's `EventContextAmount` tail).
fn capture_per_player_trigger_context(state: &mut GameState) {
    let trigger_context = ResolvingTriggerContext::capture(state);
    if let Some(frame) = state.active_ability_continuation_frame_mut() {
        frame.choose_zone_trigger_context =
            trigger_context.or_else(|| frame.pending.trigger_context.clone());
    }
}

/// CR 101.4 + CR 608.2c: Dispose a per-player iteration with no eligible
/// player left. When `accumulated == false` no player was ever chosen for, so
/// it MUST rebind a FRESH (empty) chain tracked set before the parked
/// continuation runs — mirroring the first-resolution rebind in
/// `drain_active_per_player_zone_choice`. Otherwise an EARLIER same-chain
/// producer's tracked set (e.g. Breach the Multiverse's preceding mill) stays
/// bound and a downstream `ChangeZoneAll { TrackedSet }` over-acts on that
/// stale set instead of this iteration's (empty) picks: "those chosen cards"
/// must mean exactly the cards chosen by THIS iteration. When
/// `accumulated == true` an earlier player already rebound a fresh set for this
/// iteration — leave it bound, do not clobber it.
fn finish_per_player_iteration(
    state: &mut GameState,
    ability: &ResolvedAbility,
    accumulated: bool,
    result: Option<PendingChoiceResult>,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    if let Some(result) = result {
        let unchosen = result
            .cohort
            .into_iter()
            .filter(|reference| !result.chosen.contains(reference))
            .collect();
        super::publish_instruction_result(
            state,
            result.producer.0,
            result.producer.1,
            InstructionResult::Choice(ChoiceResultBinding {
                chosen: result.chosen,
                unchosen,
            }),
        )?;
    }
    if !accumulated {
        super::publish_fresh_tracked_set(state, Vec::new());
    }
    events.push(GameEvent::EffectResolved {
        kind: EffectKind::ChooseFromZone,
        source_id: ability.source_id,
        subject: None,
    });
    Ok(())
}

/// The active per-player frame, checked against the prompt being answered: an
/// order prompt is raised with no pending pool, and an election with a pending
/// pool that has no nominee yet.
fn take_frame_for_prompt(
    state: &mut GameState,
    prompt_ability: &ResolvedAbility,
    purpose: ZoneOpponentChooserPurpose,
) -> Result<(Box<ResolvedAbility>, PerPlayerCursor), EffectError> {
    let frame = state.active_per_player_zone_choice().ok_or_else(|| {
        EffectError::InvalidParam("no per-player iteration owns this prompt".to_string())
    })?;
    let frame_awaits_prompt = match purpose {
        ZoneOpponentChooserPurpose::PerPlayerChoiceOrder => frame.current.is_none(),
        ZoneOpponentChooserPurpose::SubstituteChooser => {
            frame.current.is_some() && frame.nominee.is_none()
        }
        ZoneOpponentChooserPurpose::Ordinary
        | ZoneOpponentChooserPurpose::BindReciprocalConsume
        | ZoneOpponentChooserPurpose::SubstituteArranger
        | ZoneOpponentChooserPurpose::OutsideGameSubset => false,
    };
    if !frame_awaits_prompt || frame.ability.source_id != prompt_ability.source_id {
        return Err(EffectError::InvalidParam(
            "the active per-player iteration is not waiting on this prompt".to_string(),
        ));
    }
    let frame = state
        .take_active_per_player_zone_choice()
        .expect("the active per-player frame was just read")
        .expect("the active per-player frame was just read");
    Ok(PerPlayerCursor::of(frame))
}

/// Bind the next pool. A shared side's election must still belong to its live
/// representative and offer the chosen member. In a single-maker iteration a
/// pool that emptied since the prompt is skipped when the iteration advances.
pub(crate) fn answer_per_player_order(
    state: &mut GameState,
    prompt_ability: &ResolvedAbility,
    picked: PlayerId,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    let frame = state.active_per_player_zone_choice().ok_or_else(|| {
        EffectError::InvalidParam("no per-player iteration owns this prompt".to_string())
    })?;
    if !frame.remaining_players.contains(&picked) || !players::is_alive(state, picked) {
        return Err(EffectError::InvalidParam(format!(
            "{picked:?} is not a remaining player of this per-player iteration"
        )));
    }
    let spec = PerPlayerSpec::of(&frame.ability)?;
    if matches!(spec.chooser, ZoneChoiceChooser::Each(_)) {
        let next = next_pool(state, &frame.ability, &spec, frame.into());
        if !matches!((&state.waiting_for, next),
            (WaitingFor::ChooseFromZoneOpponentChooser { player, .. }, NextPool::Elect { maker, candidates })
            if *player == maker && candidates.contains(&picked))
        {
            return Err(EffectError::InvalidParam(
                "invalid election for the current choice group".to_string(),
            ));
        }
    }
    let (ability, mut cursor) = take_frame_for_prompt(
        state,
        prompt_ability,
        ZoneOpponentChooserPurpose::PerPlayerChoiceOrder,
    )?;
    cursor.remaining.retain(|&player| player != picked);
    cursor.current = Some(picked);
    cursor.nominee = None;
    advance_per_player_iteration(state, &ability, cursor, events)
}

/// CR 800.4g: the pending seat identifies the original chooser, even if an
/// earlier substitute has since left. Both raising and answering the election
/// use the resolving object’s current controller authority.
fn per_player_substitute_election(
    state: &GameState,
    spec: &PerPlayerSpec,
    original: PlayerId,
) -> Result<players::SubstituteChooserElection, EffectError> {
    let object = state.resolving_stack_entry.as_ref().ok_or_else(|| {
        EffectError::InvalidParam("no resolution carrier owns this election".into())
    })?;
    let preference = if matches!(spec.chooser, ZoneChoiceChooser::Each(_)) {
        players::SubstituteChooserPreference::PreserveOpponentRelation { original }
    } else {
        players::SubstituteChooserPreference::Unrestricted
    };
    let election = players::substitute_chooser_election_with_preference(state, object, preference);
    // CR 801.5a + CR 801.10 (C3): the substitute is chosen BY the elector FOR
    // the resolving object's effect — candidates lie in the elector's range
    // (the elector's 801.5a half) AND the controller's range (801.10). The
    // 800.4g election shape itself is unchanged (P2 option-b: call-site
    // filtering, no signature change).
    let controller = crate::game::stack::resolving_object_controller(state, object);
    let range_snap = crate::game::range::snapshot_for_source(state, object.source_id);
    let candidates = election
        .candidates
        .into_iter()
        .filter(|&candidate| {
            crate::game::range::player_in_range_opt(range_snap, election.elector, candidate)
                && crate::game::range::player_in_range_opt(range_snap, controller, candidate)
        })
        .collect();
    Ok(players::SubstituteChooserElection {
        elector: election.elector,
        candidates,
    })
}

/// CR 800.4g: The election's answer — the player elected to make the pending
/// pool choice. The nominee is bound to that one choice; the iteration then
/// resumes the same pending pool.
pub(crate) fn answer_substitute_chooser(
    state: &mut GameState,
    prompt_ability: &ResolvedAbility,
    elected: PlayerId,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    let frame = state.active_per_player_zone_choice().ok_or_else(|| {
        EffectError::InvalidParam("no per-player iteration owns this prompt".into())
    })?;
    let spec = PerPlayerSpec::of(&frame.ability)?;
    let original = frame
        .current
        .ok_or_else(|| EffectError::InvalidParam("no pending chooser to substitute".into()))?;
    let election = per_player_substitute_election(state, &spec, original)?;
    if !matches!(&state.waiting_for,
        WaitingFor::ChooseFromZoneOpponentChooser { player, .. } if *player == election.elector
    ) || !election.candidates.contains(&elected)
    {
        return Err(EffectError::InvalidParam(format!(
            "{elected:?} is not eligible for the current substitute election"
        )));
    }
    let (ability, mut cursor) = take_frame_for_prompt(
        state,
        prompt_ability,
        ZoneOpponentChooserPurpose::SubstituteChooser,
    )?;
    cursor.nominee = Some(elected);
    advance_per_player_iteration(state, &ability, cursor, events)
}

/// Recheck the active distributed instruction before accepting a public answer.
/// The parked prompt identifies what was offered; the frame owns the live pool.
pub(crate) fn validate_public_answer(
    state: &GameState,
    player: PlayerId,
    chosen: &[ObjectId],
) -> Result<(), EffectError> {
    let Some(frame) = state.active_per_player_zone_choice() else {
        return Ok(());
    };
    if !matches!(
        &frame.ability.effect,
        Effect::ChooseFromZone {
            chooser: ZoneChoiceChooser::Each(_),
            ..
        }
    ) {
        return Ok(());
    }
    let spec = PerPlayerSpec::of(&frame.ability)?;
    let expected_maker = frame.nominee.or(frame.current);
    if expected_maker != Some(player) || !players::is_alive(state, player) {
        return Err(EffectError::InvalidParam(
            "wrong player for the current public choice".into(),
        ));
    }
    let owner = frame
        .current
        .expect("a public choice binds its original chooser");
    // CR 801.5a (C3): validate against the same dual-gated pool the offer
    // presented — the chooser half applies at answer time too.
    let pool = spec.reduced_pool(state, &frame.ability, owner, frame.into());
    let pool = filter_candidates_to_chooser_range(state, frame.ability.source_id, player, pool);
    let valid = match chosen {
        [] => spec.up_to && !pool.is_empty(),
        [id] => pool.contains(id),
        _ => false,
    };
    if !valid {
        return Err(EffectError::InvalidParam(
            "invalid answer for the current public choice".into(),
        ));
    }
    Ok(())
}

/// CR 101.4 + CR 608.2c: Resume a per-player `ChooseFromZone { EachPlayer }`
/// iteration after the current pool pick resolves. Accumulates the chosen
/// cards into the resolution chain's tracked set (a fresh set on the first
/// pick, extended on each subsequent pick) so a downstream "put those cards
/// onto the battlefield" reads exactly the cards chosen across all players,
/// then advances to the next choice. The pick completes its pool choice, so
/// any nominee bound to it expires. Mirrors `vote::drain_active_vote_ballot`
/// through its typed frame.
pub(crate) fn drain_active_per_player_zone_choice(
    state: &mut GameState,
    answer: Option<(PlayerId, &[ObjectId])>,
    events: &mut Vec<GameEvent>,
) {
    let Some(pending) = state
        .take_active_per_player_zone_choice()
        .expect("per-player zone-choice drain may consume only its active frame")
    else {
        return;
    };
    let (ability, mut cursor) = PerPlayerCursor::of(pending);
    // Resuming an exposed frame without a player answer advances the iteration
    // without adding a decline to its public history.
    if let (
        Some((player, chosen)),
        Effect::ChooseFromZone {
            chooser: ZoneChoiceChooser::Each(_),
            ..
        },
    ) = (answer, &ability.effect)
    {
        // CR 101.4b: later players know each earlier public choice. Snapshot
        // the public face now, since the object can change or leave the game.
        let chosen = chosen.first().map(|&id| PublicZoneObject {
            id,
            public_name: state
                .objects
                .get(&id)
                .filter(|object| !object.face_down && !object.name.is_empty())
                .map(|object| object.name.clone()),
        });
        cursor
            .prior_choices
            .push(PublicZoneChoice { player, chosen });
        if let Some(seat) = cursor.current {
            cursor.completed_players.push(seat);
        }
    }

    // CR 608.2c: The FIRST resolution of this per-player iteration
    // STARTS a fresh chosen-card set — even when that first player declines (an
    // empty "up to one" pick). It must NOT extend or inherit an earlier
    // producer's tracked set: Breach the Multiverse mills first (publishing a
    // "Milled" set), so extending here would reanimate the milled cards alongside
    // the chosen ones ("those cards" = the chosen cards only, CR 608.2c).
    // `publish_fresh_tracked_set` allocates a new (possibly empty) set and rebinds
    // `chain_tracked_set_id`, overwriting the milled binding; binding it on the
    // first resolution regardless of emptiness guarantees a downstream
    // `ChangeZoneAll { TrackedSet }` acts only on this iteration's picks (an
    // all-declined loop → empty fresh set → mass move acts on nothing) instead of
    // a stale prior producer's set. Every LATER pick extends that fresh set so all
    // players' chosen cards unify under one "those cards" reference. The Cyberman /
    // impulse "milled this way" path is unaffected — it never uses this per-player
    // drain.
    let chosen = answer.map(|(_, cards)| cards).unwrap_or_default();
    if let Some(result) = &mut cursor.choice_result {
        result.chosen.extend(chosen.iter().filter_map(|id| {
            state
                .objects
                .get(id)
                .map(|object| ObjectIncarnationRef::of(*id, object.incarnation))
        }));
    }
    if cursor.accumulated {
        if !chosen.is_empty() {
            super::publish_tracked_set(state, chosen.to_vec());
        }
    } else {
        super::publish_fresh_tracked_set(state, chosen.to_vec());
        cursor.accumulated = true;
    }
    cursor.current = None;
    cursor.nominee = None;

    if let Err(error) = advance_per_player_iteration(state, &ability, cursor, events) {
        tracing::error!(?error, "per-player zone-choice iteration could not advance");
    }
}

/// Why departure reconciliation could not proceed. The frame stays parked.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PerPlayerDepartureRefusal {
    #[error("per-player iteration could not re-advance: {0}")]
    Advance(String),
}

/// CR 800.4a + CR 608.2m + CR 800.4g + CR 800.4h: After players leave the game,
/// reconcile the active per-player iteration's own prompt against the final set
/// of living players. Acts only when the active frame owns `waiting_for` (its
/// order prompt, its election prompt, or its current pool prompt); any other
/// prompt family is untouched.
///
/// The resolution is never cancelled: a spell that started resolving continues
/// to resolve fully (CR 608.2m). Re-advancing recomputes the pending choice —
/// a departed owner's objects have left the game, an ended control effect moved
/// objects between pools, a pending pool whose owner left is skipped, a choice
/// whose maker left goes to the player the rules name (CR 800.4g/800.4h) — and
/// with no eligible player left the iteration finishes and its continuation
/// resumes.
///
/// Returns `Ok(false)` when there was nothing to reconcile.
pub(crate) fn reconcile_per_player_choice_after_departure(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
) -> Result<bool, PerPlayerDepartureRefusal> {
    let Some(frame) = state.active_per_player_zone_choice() else {
        return Ok(false);
    };
    let owns_prompt = match (&state.waiting_for, frame.current) {
        (
            WaitingFor::ChooseFromZoneOpponentChooser {
                ability,
                purpose: ZoneOpponentChooserPurpose::PerPlayerChoiceOrder,
                ..
            },
            None,
        )
        | (
            WaitingFor::ChooseFromZoneOpponentChooser {
                ability,
                purpose: ZoneOpponentChooserPurpose::SubstituteChooser,
                ..
            },
            Some(_),
        ) => ability.source_id == frame.ability.source_id,
        (WaitingFor::ChooseFromZoneChoice { source_id, .. }, Some(_)) => {
            *source_id == frame.ability.source_id
        }
        _ => false,
    };
    if !owns_prompt {
        return Ok(false);
    }

    let rebound_scope = if let Effect::ChooseFromZone {
        chooser: ZoneChoiceChooser::Each(choice),
        ..
    } = frame.ability.effect
    {
        let source_id = frame.ability.source_id;
        let cast_occurrence = frame.ability.cast_occurrence;
        // CR 109.5 + CR 800.4a: bind the recomputed pool to the object's
        // controller after control effects granted to departing players end.
        let rebound = super::rebind_parked_ability_to_live_controller(state, |state| {
            Some(
                state
                    .resolution_stack
                    .active_per_player_zone_choice_mut()?
                    .ability
                    .as_mut(),
            )
        });
        // CR 109.5 + CR 800.4a: bind the same spell's remaining instructions
        // to its live controller too. The chooser owns the stack top, so the
        // only eligible continuation is its immediate parent.
        super::rebind_parked_ability_to_live_controller(state, |state| {
            let entry = state.resolving_stack_entry.as_ref()?;
            if entry.id != source_id || !matches!(entry.kind, StackEntryKind::Spell { .. }) {
                return None;
            }
            let chain = state
                .resolution_stack
                .ability_continuation_at_top_or_parent_mut()?
                .pending
                .chain
                .as_mut();
            (chain.source_id == source_id && chain.cast_occurrence == cast_occurrence)
                .then_some(chain)
        });
        rebound.map(|_| choice.scope())
    } else {
        None
    };
    let pending = state
        .take_active_per_player_zone_choice()
        .expect("the active per-player frame was just read")
        .expect("the active per-player frame was just read");
    let (ability, mut cursor) = PerPlayerCursor::of(pending);
    if let Some(scope) = rebound_scope {
        // CR 109.5 + CR 800.4a + CR 608.2d: use the live controller for
        // both the choice population and its relative starting seat.
        let anchor = distributed_choice_anchor(state, &ability);
        let spec = PerPlayerSpec::of(&ability)
            .map_err(|error| PerPlayerDepartureRefusal::Advance(error.to_string()))?;
        // CR 800.4g: keep an outstanding departed seat's designation with
        // that seat, including when its election is still unanswered.
        let nominee = cursor.nominee.take();
        if let Some(seat) = cursor.current.take() {
            if !players::is_alive(state, seat) && spec.retains_departed_slot(&ability) {
                cursor.deferred_substitutes.insert(seat, nominee);
            }
        }
        cursor
            .deferred_substitutes
            .retain(|&seat, _| player_in_iteration_scope(state, &ability, scope, seat));
        // The resolving instruction supplies this order ("starting with the
        // next opponent in turn order"): every unanswered seat acts in it,
        // anchored on the live controller, including seats whose substitute
        // is pending.
        cursor.remaining = per_player_iteration_population(
            state,
            &ability,
            scope,
            anchor,
            topology::SeatAdmission::IncludingDeparted,
        );
        cursor.remaining.retain(|seat| {
            !cursor.completed_players.contains(seat)
                && (players::is_alive(state, *seat)
                    || cursor.deferred_substitutes.contains_key(seat))
        });
        cursor
            .select_personal_anchor(state, &ability, anchor)
            .map_err(|error| PerPlayerDepartureRefusal::Advance(error.to_string()))?;
    }
    // Refresh the pool with the live controller and resume any living nominee.
    advance_per_player_iteration(state, &ability, cursor, events)
        .map_err(|e| PerPlayerDepartureRefusal::Advance(e.to_string()))?;
    if state.active_per_player_zone_choice().is_none() {
        settle_finished_per_player_iteration(state, &ability, events)
            .map_err(|e| PerPlayerDepartureRefusal::Advance(format!("{e:?}")))?;
    }
    Ok(true)
}

/// A per-player iteration finished outside its own prompt handler: hand
/// priority to a living player as the gate for the parked continuation, then
/// resume it. CR 800.4j: a departed player never receives priority.
pub(crate) fn settle_finished_per_player_iteration(
    state: &mut GameState,
    ability: &ResolvedAbility,
    events: &mut Vec<GameEvent>,
) -> Result<(), crate::game::engine::EngineError> {
    let controller = state
        .active_ability_continuation()
        .map(|continuation| continuation.chain.controller)
        .unwrap_or(ability.controller);
    let player = if players::is_alive(state, controller) {
        controller
    } else {
        players::next_player_in_turn_order(state, controller)
    };
    state.set_waiting_for(WaitingFor::Priority { player });
    crate::game::engine::resume_pending_continuation_if_priority(state, events)
}

/// Validate the active per-player frame and migrate a legacy (v97) pool
/// prompt whose frame predates `current`. The migration applies only when
/// `waiting_for` is that frame's own `ChooseFromZoneChoice`.
///
/// Provenance, not containment, establishes the owner: v97 popped the next
/// player and parked the population suffix strictly after them, so
/// `remaining_players` must be the suffix of the static population and the
/// owner is the member immediately preceding it. The owner must still be in
/// the game (a departed preceding member is either a stale owner or a player
/// who left before the iteration began; the snapshot cannot say which). Only
/// after provenance is established is live containment checked, as
/// consistency: every prompt card still in the game must lie in the owner's
/// pool. Anything else rejects the snapshot.
pub(crate) fn migrate_legacy_per_player_frame_on_restore(
    state: &mut GameState,
) -> Result<(), String> {
    let Some(frame) = state.active_per_player_zone_choice() else {
        return Ok(());
    };
    validate_distributed_choice(&frame.ability.effect).map_err(|error| error.to_string())?;
    if !frame.completed_players.is_empty()
        && (frame.completed_players.len() != frame.prior_choices.answering_players().count()
            || frame
                .completed_players
                .iter()
                .enumerate()
                .any(|(index, seat)| {
                    frame.current == Some(*seat)
                        || frame.remaining_players.contains(seat)
                        || frame.completed_players[..index].contains(seat)
                }))
    {
        return Err(
            "per-player completed seats are inconsistent with the pending seats or public answers"
                .into(),
        );
    }
    if !frame.deferred_substitutes.is_empty() {
        let spec = PerPlayerSpec::of(&frame.ability).map_err(|error| error.to_string())?;
        let ZoneChoiceChooser::Each(choice) = spec.chooser else {
            return Err("deferred substitutes require a distributed per-player choice".into());
        };
        if !spec.retains_departed_slot(&frame.ability)
            || frame.deferred_substitutes.iter().any(|(&seat, nominee)| {
                frame.current == Some(seat)
                    || !frame.remaining_players.contains(&seat)
                    || !state.seat_order.contains(&seat)
                    || players::is_alive(state, seat)
                    || !player_in_iteration_scope(state, &frame.ability, choice.scope(), seat)
                    || nominee
                        .is_some_and(|player| player == seat || !state.seat_order.contains(&player))
            })
        {
            return Err("deferred substitutes are inconsistent with the pending seats".into());
        }
    }
    if frame.current.is_some() {
        return Ok(());
    }
    let prompt_cards = match &state.waiting_for {
        WaitingFor::ChooseFromZoneChoice {
            source_id, cards, ..
        } if *source_id == frame.ability.source_id => cards.clone(),
        _ => return Ok(()),
    };
    const UNESTABLISHED: &str =
        "RESTORE_INCOMPATIBLE_POOL_OWNER: legacy per-player pool owner cannot be established";
    let scope = match &frame.ability.effect {
        Effect::ChooseFromZone {
            zone_owner: ZoneOwner::Each(scope),
            ..
        } => *scope,
        _ => return Err(UNESTABLISHED.to_string()),
    };
    let population = per_player_iteration_population(
        state,
        &frame.ability,
        scope,
        None,
        topology::SeatAdmission::IncludingDeparted,
    );
    let suffix_start = population.len().checked_sub(frame.remaining_players.len());
    let owner = match suffix_start {
        Some(start) if population[start..] == frame.remaining_players[..] && start > 0 => {
            population[start - 1]
        }
        _ => return Err(UNESTABLISHED.to_string()),
    };
    if !players::is_alive(state, owner) {
        return Err(UNESTABLISHED.to_string());
    }
    let spec = PerPlayerSpec::of(&frame.ability).map_err(|e| e.to_string())?;
    let pool = spec.reduced_pool(state, &frame.ability, owner, frame.into());
    let consistent = prompt_cards
        .iter()
        .filter(|id| {
            state
                .objects
                .get(id)
                .is_some_and(|object| object.zone == spec.zone)
        })
        .all(|id| pool.contains(id));
    if !consistent {
        return Err("RESTORE_INCOMPATIBLE_POOL_OWNER: legacy per-player pool prompt is inconsistent with its owner".to_string());
    }
    let mut frame = state
        .resolution_stack
        .take_active_per_player_zone_choice()
        .map_err(|e| e.to_string())?
        .expect("the active per-player frame was just read");
    frame.current = Some(owner);
    state.resolution_stack.push_per_player_zone_choice(frame);
    Ok(())
}

/// CR 101.4: Candidate cards in a SINGLE player's zone(s) for a per-player
/// iteration, applying the effect's filter. Unlike `collect_direct_zone_cards`,
/// the owner is supplied explicitly (the iterating player), so the tracked-set
/// short-circuit in `resolve_candidate_cards` is bypassed — each player's
/// graveyard is scanned independently.
fn collect_player_zone_cards(
    state: &GameState,
    ability: &ResolvedAbility,
    owner: PlayerId,
    zone: Zone,
    additional_zones: &[Zone],
    filter: Option<&TargetFilter>,
) -> Vec<ObjectId> {
    let filter_ctx = FilterContext::from_ability(ability);
    // CR 607.2a: a pile filter's direct `ExiledBySource` membership reads the link store once for this scan, not per candidate.
    let pile = filter.and_then(|filter| scan_linked_pile(state, filter, &filter_ctx));
    let filter_ctx = filter_ctx.scoped_to(&pile);
    let mut zones = Vec::with_capacity(1 + additional_zones.len());
    zones.push(zone);
    zones.extend_from_slice(additional_zones);
    zones
        .into_iter()
        .flat_map(|zone| object_ids_in_player_zone(state, owner, zone))
        .filter(|id| {
            filter.is_none_or(|filter| matches_target_filter(state, *id, filter, &filter_ctx))
        })
        .collect()
}

/// CR 608.2c + CR 608.2d: Resolve the candidate card pool for a
/// tracked-set pick.
///
/// Priority order (the `Legacy` provenance; every other
/// [`ZoneChoiceCandidateSource`] short-circuits to its single authority — see
/// the match below, notably `CostPaidObjects`, which reads only this ability's
/// own cost-paid objects and has no fallback at all):
/// 1. The current resolution chain's tracked set, including an empty set.
/// 2. The latest non-empty tracked set from any prior publish in this game.
/// 3. Explicit `TargetRef::Object` targets on the ability.
/// 4. Direct zone scan (`zone` + `additional_zones`).
///
/// CR 101.4: a per-player [`ZoneOwner::Each`] has no single pool at all — it
/// resolves one prompt per player through `prompt_next_each_player` — so it is
/// rejected here rather than deeper in the owner resolution. The rejection has
/// to precede the tracked-set fast paths above: those return before the owner
/// is ever read, which would otherwise hand a per-player choice the whole
/// global or prior-chain set. No caller reaches this with `Each` on a supported
/// path (`resolve` returns to the per-player iteration first, and
/// `resolve_with_choosing_player` is only entered from below that return), so
/// the arm exists to keep an unsupported combination loud instead of silently
/// answered. Each player's pool reads the source-bound candidates through
/// `source_bound_candidates`, narrowed to that player's zone(s).
fn resolve_candidate_cards(
    state: &GameState,
    ability: &ResolvedAbility,
    zone: Zone,
    additional_zones: &[Zone],
    zone_owner: ZoneOwner,
    filter: Option<&TargetFilter>,
    candidate_source: ZoneChoiceCandidateSource,
) -> Result<Vec<ObjectId>, EffectError> {
    if matches!(zone_owner, ZoneOwner::Each(_)) {
        return Err(EffectError::MissingParam(
            "ChooseFromZone Each resolves per-player and has no single candidate pool".to_string(),
        ));
    }

    match candidate_source {
        ZoneChoiceCandidateSource::Direct => {
            return collect_direct_zone_cards(
                state,
                ability,
                zone,
                additional_zones,
                zone_owner,
                filter,
            );
        }
        ZoneChoiceCandidateSource::LibraryTop => {
            library_top_shape(&ability.effect)?;
            let Effect::ChooseFromZone { count, .. } = &ability.effect else {
                return Err(EffectError::MissingParam(
                    "ChooseFromZone LibraryTop count".to_string(),
                ));
            };
            let owner = resolve_zone_owner(state, ability, zone_owner)?;
            return Ok(library_top_candidates(state, owner, *count as usize));
        }
        ZoneChoiceCandidateSource::Tracked
        | ZoneChoiceCandidateSource::CostPaidObjects
        | ZoneChoiceCandidateSource::ParentTargets => {
            return Ok(source_bound_candidates(
                state,
                ability,
                zone,
                additional_zones,
                filter,
                candidate_source,
            )
            .unwrap_or_default());
        }
        ZoneChoiceCandidateSource::Legacy => {}
    }

    if let Some(cards) = chain_tracked_set_cards(state, ability) {
        return Ok(retain_matching_candidates(state, ability, cards, filter));
    }

    let cards = crate::game::targeting::latest_tracked_set_id(state)
        .and_then(|id| state.tracked_object_sets.get(&id).cloned())
        .unwrap_or_else(|| {
            ability
                .targets
                .iter()
                .filter_map(|t| match t {
                    TargetRef::Object(id) => Some(*id),
                    _ => None,
                })
                .collect()
        });

    let cards = if cards.is_empty() {
        collect_direct_zone_cards(state, ability, zone, additional_zones, zone_owner, filter)?
    } else {
        retain_matching_candidates(state, ability, cards, filter)
    };

    Ok(cards)
}

/// CR 608.2c + CR 608.2d: the candidates of a source-bound pool — the
/// objects the provenance names, filtered — or `None` for `Direct` and
/// `Legacy`, which read zones. The single-pool resolver
/// (`resolve_candidate_cards`) and each player's pool of a per-player
/// iteration (`PerPlayerSpec::pool`) both read it.
fn source_bound_candidates(
    state: &GameState,
    ability: &ResolvedAbility,
    zone: Zone,
    additional_zones: &[Zone],
    filter: Option<&TargetFilter>,
    candidate_source: ZoneChoiceCandidateSource,
) -> Option<Vec<ObjectId>> {
    match candidate_source {
        ZoneChoiceCandidateSource::Direct
        | ZoneChoiceCandidateSource::Legacy
        | ZoneChoiceCandidateSource::LibraryTop => None,
        ZoneChoiceCandidateSource::Tracked => Some(retain_matching_candidates(
            state,
            ability,
            chain_tracked_set_cards(state, ability).unwrap_or_default(),
            filter,
        )),
        // CR 400.7j + CR 601.2h + CR 602.2b + CR 608.2d: the candidates are the
        // objects THIS ability's own cost moved into the requested (public) zone —
        // Coin of Fate's "Exile two creature cards from your graveyard" activation
        // cost, whose effect then says "An opponent chooses one of the exiled
        // cards". The cost payment recorded those referents on the resolving
        // ability, so the pool is source-bound: no tracked set, no explicit
        // targets, no direct zone scan (which would offer every unrelated card
        // sitting in exile).
        //
        // The record is a SNAPSHOT of the payment; legality is live on two axes:
        //
        //   * CR 400.7 — identity. A cost-exiled card that LEFT exile and came
        //     back (e.g. Pull from Eternity to the graveyard, then re-exiled by
        //     Scrabbling Claws) is a new object with no relation to the one the
        //     cost moved, so it is no longer one of "the exiled cards". The
        //     engine reuses `ObjectId` across zone changes, so storage id alone
        //     cannot separate "still the bound object" from "a new object at the
        //     same id" — `CostPaidObjectSnapshot::is_current` compares the
        //     incarnation epoch, which can. That epoch is pinned past the cost's
        //     OWN move by `settle_cost_paid_provenance_recursive` (CR 400.7j), so only
        //     a LATER move reads as stale.
        //   * CR 608.2d — zone. A referent whose object has since left the
        //     requested zone (the sacrificed source, recorded by the same cost
        //     and now in the graveyard), or no longer exists at all, is not a
        //     legal choice and is dropped.
        //
        // Payment order is preserved so the prompt lists the cards in the order
        // they were paid.
        ZoneChoiceCandidateSource::CostPaidObjects => {
            let mut zones = Vec::with_capacity(1 + additional_zones.len());
            zones.push(zone);
            zones.extend_from_slice(additional_zones);
            let mut candidates: Vec<ObjectId> = Vec::new();
            for record in ability.cost_paid_objects.iter() {
                // CR 400.7: `live_object_id` is the provenance authority: a
                // membership-only legacy/hidden-discard record, and a stale
                // captured record, both fail closed rather than rebinding a
                // reused storage id.
                let Some(id) = record.live_object_id(state) else {
                    continue;
                };
                // A cost can stamp the same object through more than one recording
                // site; an object must not be offered twice.
                if candidates.contains(&id) {
                    continue;
                }
                if state
                    .objects
                    .get(&id)
                    .is_some_and(|object| zones.contains(&object.zone))
                {
                    candidates.push(id);
                }
            }
            Some(retain_matching_candidates(
                state, ability, candidates, filter,
            ))
        }
        // CR 608.2c + CR 608.2d: the batch the preceding instruction or the
        // trigger event handed over, still in the requested zone(s). CR 400.7: an
        // object that left and came back is a new object, not one of them.
        // CR 702.26b: a phased-out permanent can't be chosen.
        ZoneChoiceCandidateSource::ParentTargets => {
            let mut zones = Vec::with_capacity(1 + additional_zones.len());
            zones.push(zone);
            zones.extend_from_slice(additional_zones);
            let mut candidates: Vec<ObjectId> = Vec::new();
            for target in &ability.targets {
                let TargetRef::Object(id) = target else {
                    continue;
                };
                if !candidates.contains(id)
                    && keyed_target_pin_is_current(&ability.target_incarnations, *id, state)
                    && state.objects.get(id).is_some_and(|object| {
                        zones.contains(&object.zone)
                            && (object.zone != Zone::Battlefield || object.is_phased_in())
                    })
                {
                    candidates.push(*id);
                }
            }
            Some(retain_matching_candidates(
                state, ability, candidates, filter,
            ))
        }
    }
}

/// CR 608.2d: Narrow a tracked-set (or explicit-target) candidate pool through
/// the effect's own card filter. A typed restriction like "choose a NONLAND
/// card exiled this way" (Plargg and Nassari, Author of Shadows) must constrain
/// the pool even when the candidates arrive from the chain's tracked set — the
/// set records every card the preceding clause exiled, lands included, but only
/// the nonland ones are legal picks. `filter: None` (the bare "choose one of
/// them" anaphor) keeps the raw set, preserving the untyped tracked-set path.
fn retain_matching_candidates(
    state: &GameState,
    ability: &ResolvedAbility,
    cards: Vec<ObjectId>,
    filter: Option<&TargetFilter>,
) -> Vec<ObjectId> {
    let Some(filter) = filter else {
        return cards;
    };
    let filter_ctx = FilterContext::from_ability(ability);
    // CR 607.2a: a pile filter's direct `ExiledBySource` membership reads the link store once for this scan, not per candidate.
    let pile = scan_linked_pile(state, filter, &filter_ctx);
    let filter_ctx = filter_ctx.scoped_to(&pile);
    cards
        .into_iter()
        .filter(|id| matches_target_filter(state, *id, filter, &filter_ctx))
        .collect()
}

/// CR 608.2c + CR 731.3c: the chain set's population for a chain-pool chooser:
/// the members, then the components this reader finds (D2, D7). `None` when
/// there is no chain set.
fn chain_tracked_set_cards(state: &GameState, ability: &ResolvedAbility) -> Option<Vec<ObjectId>> {
    let chain_id = state.chain_tracked_set_id?;
    state.tracked_object_sets.contains_key(&chain_id).then(|| {
        crate::game::merge::tracked_set_found_objects(state, chain_id, Some(ability), None)
    })
}

/// The shape a [`ZoneChoiceCandidateSource::LibraryTop`] pick requires,
/// returning the pick's gather role. The pool is exactly the top `count` cards
/// of one owner's declared library (`zone` is the library, with no
/// `additional_zones`, no `filter` and a single-owner `zone_owner`), and it is
/// taken whole by [`resolve_library_top`], so nothing may shape a selection
/// from it: the selection is the default (not `Random`, whose chain route
/// spends a random draw permuting the pool), with no `up_to`, no `constraint`
/// and no reciprocal role. The `selection` and `chooser` are inert
/// placeholders, pinned to their defaults (`Chosen`, `Controller`) so no other
/// value is read as meaning something. The pick exists only inside a gathering
/// instruction, so it must carry a gather role.
// CR 401.2: players can't look at cards in a library, so the top-of-library pool is identified by order alone and never offered to a chooser.
fn library_top_shape(effect: &Effect) -> Result<ZoneChoiceGatherRole, EffectError> {
    match effect {
        Effect::ChooseFromZone {
            zone: Zone::Library,
            additional_zones,
            zone_owner,
            filter: None,
            selection: CardSelectionMode::Chosen,
            chooser: ZoneChoiceChooser::Controller,
            up_to: false,
            constraint: None,
            reciprocal_role: None,
            gather_role: Some(role),
            ..
        } if additional_zones.is_empty() && names_single_owner(*zone_owner) => Ok(*role),
        _ => Err(EffectError::MissingParam(
            "ChooseFromZone LibraryTop requires a gathered, unfiltered single-owner library pool taken whole"
                .to_string(),
        )),
    }
}

/// Does `zone_owner` name one player's zone, rather than a per-player
/// iteration or every owner's zone at once?
fn names_single_owner(zone_owner: ZoneOwner) -> bool {
    match zone_owner {
        ZoneOwner::Controller
        | ZoneOwner::TargetedPlayer
        | ZoneOwner::Opponent
        | ZoneOwner::ScopedPlayer => true,
        ZoneOwner::Each(_) | ZoneOwner::AllOwners => false,
    }
}

/// The pick's role in its gathering instruction, if it has one.
fn gather_role_of(effect: &Effect) -> Option<ZoneChoiceGatherRole> {
    match effect {
        Effect::ChooseFromZone { gather_role, .. } => *gather_role,
        _ => None,
    }
}

/// Is this random pick the one random shape that honors a gather role: a
/// `Direct` read of one owner's zone, with no reciprocal role?
fn random_pick_gathers(effect: &Effect) -> bool {
    matches!(
        effect,
        Effect::ChooseFromZone {
            zone_owner,
            candidate_source: ZoneChoiceCandidateSource::Direct,
            reciprocal_role: None,
            ..
        } if names_single_owner(*zone_owner)
    )
}

/// CR 608.2c + CR 608.2f: publish one pick of a gathering instruction as its
/// role says. `Opens` publishes a fresh set even when the pick is empty, so the
/// instruction's single action never reads a set an earlier instruction of the
/// same resolution published; `Joins` adds a non-empty pick to the set the
/// opener opened. `None` publishes nothing: an ordinary pick is handed on as its
/// targets only.
fn publish_gathered_pick(
    state: &mut GameState,
    gather_role: Option<ZoneChoiceGatherRole>,
    picked: Vec<ObjectId>,
) {
    match gather_role {
        None => {}
        Some(ZoneChoiceGatherRole::Opens) => {
            super::publish_fresh_tracked_set(state, picked);
        }
        Some(ZoneChoiceGatherRole::Joins) if !picked.is_empty() => {
            super::publish_tracked_set(state, picked);
        }
        Some(ZoneChoiceGatherRole::Joins) => {}
    }
}

/// CR 401.2: settle a [`ZoneChoiceCandidateSource::LibraryTop`] pick. Its
/// pool is the top `count` cards of the single owner's library, top first, and
/// it is taken whole: no prompt is raised and no random draw is made. A refused
/// shape ([`library_top_shape`]) fails closed before anything happens; a
/// per-player owner is one such shape, as `PerPlayerSpec::of` refuses it.
///
/// The pick reaches the following text through the gathering instruction's
/// tracked set, published by its role ([`publish_gathered_pick`]). CR 608.2b:
/// when the owner can't be determined (the subject the pick reads became an
/// illegal target), the part of the effect that needs it doesn't happen, so the
/// pool is empty — and an opening leg still opens its instruction's set, so the
/// instruction's action never falls back to an earlier instruction's set.
fn resolve_library_top(
    state: &mut GameState,
    ability: &ResolvedAbility,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    let gather_role = library_top_shape(&ability.effect)?;
    let Effect::ChooseFromZone {
        count, zone_owner, ..
    } = &ability.effect
    else {
        return Err(EffectError::MissingParam("ChooseFromZone".to_string()));
    };
    let picked = resolve_zone_owner(state, ability, *zone_owner)
        .map(|owner| library_top_candidates(state, owner, *count as usize))
        .unwrap_or_default();
    if picked.is_empty() {
        state.last_parent_target_missing_reason = Some(ParentTargetMissingReason::ChooseFromZone);
    }
    publish_gathered_pick(state, Some(gather_role), picked);
    events.push(GameEvent::EffectResolved {
        kind: EffectKind::ChooseFromZone,
        source_id: ability.source_id,
        subject: None,
    });
    Ok(())
}

/// CR 401.2: the top `count` cards of `owner`'s library, top first. The
/// library's order identifies them; nobody looks at them.
fn library_top_candidates(state: &GameState, owner: PlayerId, count: usize) -> Vec<ObjectId> {
    object_ids_in_player_zone(state, owner, Zone::Library)
        .into_iter()
        .take(count)
        .collect()
}

fn collect_direct_zone_cards(
    state: &GameState,
    ability: &ResolvedAbility,
    zone: Zone,
    additional_zones: &[Zone],
    zone_owner: ZoneOwner,
    filter: Option<&TargetFilter>,
) -> Result<Vec<ObjectId>, EffectError> {
    let filter_ctx = FilterContext::from_ability(ability);
    // CR 607.2a: a pile filter's direct `ExiledBySource` membership reads the link store once for this scan, not per candidate.
    let pile = filter.and_then(|filter| scan_linked_pile(state, filter, &filter_ctx));
    let filter_ctx = filter_ctx.scoped_to(&pile);
    let mut zones = Vec::with_capacity(1 + additional_zones.len());
    zones.push(zone);
    zones.extend_from_slice(additional_zones);

    // CR 701.38d: For ScopedPlayer on Battlefield, scan ALL battlefield
    // permanents and rely on the filter (FilterProp::Owned { ScopedPlayer })
    // to restrict to objects owned by the voter. This is necessary because
    // "owned by" is distinct from "controlled by" — the voter may own
    // permanents that another player controls.
    if matches!(zone_owner, ZoneOwner::ScopedPlayer)
        && zones.iter().any(|z| matches!(z, Zone::Battlefield))
    {
        return Ok(state
            .battlefield
            .iter()
            .copied()
            .filter(|id| state.objects.get(id).is_some_and(|obj| obj.is_phased_in()))
            .filter(|id| {
                filter.is_none_or(|filter| matches_target_filter(state, *id, filter, &filter_ctx))
            })
            .collect());
    }

    // CR 400.1 + CR 607.2a: For AllOwners, scan the referenced zone(s) across
    // EVERY player and rely entirely on the filter to scope. Exile is a zone
    // shared by all players (CR 400.1), and "exiled with [source]" is a
    // linked-ability reference (CR 607.2a) whose membership ignores ownership,
    // so owner-gating would drop the opponent-owned cards Koh exiled before the
    // filter ever runs. Mirrors the ScopedPlayer-on-Battlefield branch above:
    // scan broadly, let the filter (here ExiledBySource) narrow. Kept general
    // for all zones — the union across players reduces to the whole shared
    // exile zone for Exile and to each player's own zone for per-player zones,
    // with every object counted once (each object has exactly one owner).
    if matches!(zone_owner, ZoneOwner::AllOwners) {
        let owners: Vec<PlayerId> = state.players.iter().map(|p| p.id).collect();
        return Ok(owners
            .into_iter()
            .flat_map(|owner| {
                zones
                    .iter()
                    .flat_map(|&zone| object_ids_in_player_zone(state, owner, zone))
                    .collect::<Vec<_>>()
            })
            .filter(|id| {
                filter.is_none_or(|filter| matches_target_filter(state, *id, filter, &filter_ctx))
            })
            .collect());
    }

    let owner = resolve_zone_owner(state, ability, zone_owner)?;

    Ok(zones
        .into_iter()
        .flat_map(|zone| object_ids_in_player_zone(state, owner, zone))
        .filter(|id| {
            filter.is_none_or(|filter| matches_target_filter(state, *id, filter, &filter_ctx))
        })
        .collect())
}

fn distributed_choice_anchor(
    state: &GameState,
    ability: &ResolvedAbility,
) -> Option<players::ResolvedTurnOrderAnchor> {
    players::explicit_apnap_anchor(state, ability.starting_with.clone(), ability.controller)
}

/// CR 101.4 + CR 101.4c: The players a [`ZoneOwner::Each`] iteration walks, in
/// group order from the explicit anchor or active player. One authority for every population leaf,
/// so a new leaf is a match arm here rather than a new `ZoneOwner` sibling.
/// This APNAP walk enumerates candidate players only. When one player makes
/// every per-player choice, CR 101.4c lets that player order those choices;
/// `advance_per_player_iteration` carries out the controller-selected order.
fn per_player_iteration_population(
    state: &GameState,
    ability: &ResolvedAbility,
    scope: PerPlayerScope,
    anchor: Option<players::ResolvedTurnOrderAnchor>,
    admission: topology::SeatAdmission,
) -> Vec<PlayerId> {
    let start_seat = anchor.map(players::ResolvedTurnOrderAnchor::start_seat);
    topology::apnap_order_admitting(state, start_seat.unwrap_or(state.active_player), admission)
        .into_iter()
        .filter(|&player| player_in_iteration_scope(state, ability, scope, player))
        // CR 801.10 + CR 801.5c (C3): a distributed ("each") iteration skips
        // seats outside the controller's range with NO substitution — each
        // seat's choice admits only itself as appropriate.
        .filter(|&player| {
            crate::game::range::player_in_range_opt(
                crate::game::range::snapshot_for_source(state, ability.source_id),
                ability.controller,
                player,
            )
        })
        .collect()
}

/// The instruction's scope, independently of whether the seat is still live.
fn player_in_iteration_scope(
    state: &GameState,
    ability: &ResolvedAbility,
    scope: PerPlayerScope,
    player: PlayerId,
) -> bool {
    match scope {
        PerPlayerScope::AllPlayers => true,
        // CR 102.3: "each OTHER player" is every player but the controller.
        // Deliberately not `players::opponents`: that set is team-relative and
        // excludes a teammate, whom this wording includes.
        PerPlayerScope::OtherPlayers => player != ability.controller,
        // CR 102.2 + CR 102.3: "each opponent" is team-relative — a teammate is
        // not an opponent.
        PerPlayerScope::Opponents => players::is_opponent(state, ability.controller, player),
        // CR 115.1: the iterated set is the ability's CHOSEN `Player` targets.
        // CR 601.2c: an "up to N" selection may be empty — the loop then
        // disposes immediately and the parked continuation runs with an empty
        // tracked set.
        PerPlayerScope::TargetedPlayers => ability.targets.contains(&TargetRef::Player(player)),
    }
}

fn resolve_zone_owner(
    state: &GameState,
    ability: &ResolvedAbility,
    zone_owner: ZoneOwner,
) -> Result<PlayerId, EffectError> {
    match zone_owner {
        // CR 109.5: "you"/"your" on an object refer to that object's CONTROLLER
        // — the printed controller of the spell or ability — never the player a
        // per-player fan-out happens to be iterating. The `player_scope` fan-out
        // rebinds `ability.controller` to the iterated player and preserves the
        // printed controller in `original_controller`
        // (`effects/mod.rs:14389-14397` and `:13039-13041`, which also bind
        // `scoped_player` to the same iterated player). Reading `controller`
        // here made "a creature card in your graveyard" scan each ITERATED
        // OPPONENT's graveyard.
        //
        // A clause that genuinely wants the iterated player's zone has a
        // correct home in `ZoneOwner::ScopedPlayer`, which resolves the same
        // binding the fan-out sets. Two cards will want it once their parses are
        // repaired — Every Hope Shall Vanish ("a nonland card from each of those
        // hands"), whose choice is a parser gap, and Tariff ("the creature they
        // control"), which misparses to `zone: Exile` and so observes nothing here.
        ZoneOwner::Controller => Ok(ability.original_controller.unwrap_or(ability.controller)),
        ZoneOwner::TargetedPlayer => ability
            .targets
            .iter()
            .find_map(|target| match target {
                TargetRef::Player(player) => Some(*player),
                _ => None,
            })
            .ok_or_else(|| EffectError::MissingParam("ChooseFromZone targeted player".to_string())),
        ZoneOwner::Opponent => players::opponents(state, ability.controller)
            .into_iter()
            .next()
            .ok_or_else(|| EffectError::MissingParam("ChooseFromZone opponent".to_string())),
        // CR 701.38d: The scoped player (voter) supplies the zone.
        ZoneOwner::ScopedPlayer => Ok(ability.scoped_player.unwrap_or(ability.controller)),
        // CR 101.4: `EachPlayer` / `EachOpponent` resolve a *set* of zone
        // owners, not one — they are handled by `prompt_next_each_player`, which
        // scans each iterated player's zone directly and never routes here.
        // CR 101.4: `Each` resolves a *set* of zone owners, not one — it is
        // handled by `prompt_next_each_player`, which scans each iterated
        // player's zone directly and never routes here.
        ZoneOwner::Each(_) => Err(EffectError::MissingParam(
            "ChooseFromZone Each resolves per-player, not via a single owner".to_string(),
        )),
        // CR 400.1: `AllOwners` scans a zone shared across EVERY owner, not a
        // single one — it is handled by the early return in
        // `collect_direct_zone_cards` and never routes through this
        // single-owner resolver.
        ZoneOwner::AllOwners => Err(EffectError::MissingParam(
            "ChooseFromZone AllOwners scans all owners, not via single owner".to_string(),
        )),
    }
}

fn object_ids_in_player_zone(state: &GameState, player: PlayerId, zone: Zone) -> Vec<ObjectId> {
    let Some(player_state) = state.players.iter().find(|p| p.id == player) else {
        return Vec::new();
    };

    match zone {
        Zone::Hand => player_state.hand.iter().copied().collect(),
        Zone::Library => state.library_of(player_state.id).iter().copied().collect(),
        Zone::Graveyard => state
            .graveyard_of(player_state.id)
            .iter()
            .copied()
            .collect(),
        // CR 108.2 + CR 109.1: the choice is among the cards the player owns
        // in exile; the CR 723.3c retained prepare copy is not a card.
        Zone::Exile => state
            .exile
            .iter()
            .copied()
            .filter(|id| {
                state
                    .objects
                    .get(id)
                    .is_some_and(|obj| obj.owner == player && obj.is_card_population_member())
            })
            .collect(),
        Zone::Battlefield => state
            .battlefield
            .iter()
            .copied()
            .filter(|id| {
                state
                    .objects
                    .get(id)
                    .is_some_and(|obj| obj.controller == player && obj.is_phased_in())
            })
            .collect(),
        Zone::Stack => state
            .stack
            .iter()
            .filter(|entry| entry.controller == player)
            .map(|entry| entry.id)
            .collect(),
        Zone::Command => Vec::new(),
    }
}

/// CR 608.2c-e: Resolve the `Chooser` enum to an actual `PlayerId`.
/// For `Opponent`, first checks ability targets for a pre-targeted opponent player
/// (definitions exported before "target opponent chooses" lowered to a
/// `DeclaredPlayer` chooser), then falls back to the first opponent in APNAP order.
fn resolve_chooser(
    state: &GameState,
    ability: &ResolvedAbility,
    chooser: ZoneChoiceChooser,
) -> Result<PlayerId, EffectError> {
    match chooser {
        ZoneChoiceChooser::Controller => Ok(ability.controller),
        ZoneChoiceChooser::Each(_) => Err(EffectError::InvalidParam(
            "a distributed zone choice requires its iteration".into(),
        )),
        ZoneChoiceChooser::Opponent => {
            // Check if an opponent was already targeted by the spell.
            if let Some(targeted_opponent) = ability.targets.iter().find_map(|t| match t {
                TargetRef::Player(id) if *id != ability.controller => Some(*id),
                _ => None,
            }) {
                // CR 801.5c (C3): a targeted chooser in the controller's range
                // is asked directly; one outside it cannot make the choice, so
                // the closest opponent left of the controller makes it instead.
                if crate::game::range::player_in_range_opt(
                    crate::game::range::snapshot_for_source(state, ability.source_id),
                    ability.controller,
                    targeted_opponent,
                ) {
                    return Ok(targeted_opponent);
                }
                return Ok(players::closest_chooser_left(
                    state,
                    ability.controller,
                    crate::types::ability::PlayerRelation::Opponent,
                )
                .unwrap_or(ability.controller));
            }
            // Fallback: first opponent in APNAP order (CR-correct for 2-player).
            //
            // CR 115.10a + CR 608.2d: `choosable_opponents` — the SAME authority the
            // multi-candidate prompt above consults — not the raw `opponents`. The two
            // differ by `player_exists_for_choice`, i.e. by PHASED-OUT seats, since
            // `opponents` filters only on `is_alive`. Routing the >= 2 path through the
            // choice authority while leaving this < 2 path on the raw list made the two
            // disagree about who is choosable, and it did so in the one case that gets
            // NO prompt: a phased-out seat could be handed the choice instead of the
            // only legal opponent, with nothing on screen to reveal it.
            //
            // Empty (every opponent phased out or gone) still degrades to the
            // controller, which is the fail-closed direction and what CR 608.2d asks
            // for — an impossible choice is not offered. Under an active range
            // snapshot, though, empty means no IN-RANGE opponent exists while
            // living opponents may remain out of range — CR 801.5c then binds
            // the closest opponent left (no prompt); only with no living
            // opponent at all does the controller degrade survive.
            match players::choosable_opponents(state, ability.controller)
                .into_iter()
                .next()
            {
                Some(first) => Ok(first),
                None if crate::game::range::snapshot_for_source(state, ability.source_id)
                    .is_some() =>
                {
                    Ok(players::closest_chooser_left(
                        state,
                        ability.controller,
                        crate::types::ability::PlayerRelation::Opponent,
                    )
                    .unwrap_or(ability.controller))
                }
                None => Ok(ability.controller),
            }
        }
        // CR 608.2c: the resolved zone owner makes the choice. Under an
        // `Each*` zone owner the per-iteration loop passes the iterated owner
        // directly (`prompt_next_each_player`) and never routes here; the
        // single-owner forms resolve through the shared zone-owner authority,
        // failing closed to the controller (CR 608.2d: an impossible choice is
        // not offered).
        ZoneChoiceChooser::OwningPlayer => match &ability.effect {
            Effect::ChooseFromZone { zone_owner, .. } => {
                Ok(resolve_zone_owner(state, ability, *zone_owner).unwrap_or(ability.controller))
            }
            _ => Ok(ability.controller),
        },
        ZoneChoiceChooser::ImmediatePriorSelectedCardOwner { player } => player.ok_or_else(|| {
            EffectError::MissingParam(
                "reciprocal ChooseFromZone consumer has no bound card owner".to_string(),
            )
        }),
        // CR 608.2b: an announced player who is no longer a legal target names nobody.
        // CR 801.5c (C3): under an active range snapshot, an announced player who is
        // alive but outside the controller's range of influence cannot make the choice,
        // so the closest opponent left of the controller makes it instead — mirroring
        // the legacy targeted-opponent arm above, including stack-illegal slots whose
        // target dropped out of range.
        ZoneChoiceChooser::DeclaredPlayer { group } => {
            if let Some(player) =
                crate::game::targeting::resolve_live_declared_player(state, ability, group)
            {
                if crate::game::range::player_in_range_opt(
                    crate::game::range::snapshot_for_source(state, ability.source_id),
                    ability.controller,
                    player,
                ) {
                    return Ok(player);
                }
                return Ok(players::closest_chooser_left(
                    state,
                    ability.controller,
                    crate::types::ability::PlayerRelation::Opponent,
                )
                .unwrap_or(ability.controller));
            }
            if crate::game::range::snapshot_for_source(state, ability.source_id).is_some() {
                if let Some(raw) =
                    crate::game::targeting::resolve_live_declared_player_ignoring_legality(
                        state, ability, group,
                    )
                {
                    if !crate::game::range::player_in_range_opt(
                        crate::game::range::snapshot_for_source(state, ability.source_id),
                        ability.controller,
                        raw,
                    ) {
                        return Ok(players::closest_chooser_left(
                            state,
                            ability.controller,
                            crate::types::ability::PlayerRelation::Opponent,
                        )
                        .unwrap_or(ability.controller));
                    }
                }
            }
            Err(EffectError::MissingParam(
                "ChooseFromZone declared-player chooser names no player".to_string(),
            ))
        }
    }
}

fn resolve_empty_reciprocal_producer(
    state: &mut GameState,
    reciprocal_role: Option<ReciprocalZoneChoiceRole>,
) -> Result<(), EffectError> {
    if matches!(reciprocal_role, Some(ReciprocalZoneChoiceRole::Produce)) {
        super::publish_fresh_tracked_set(state, Vec::new());
    }
    Ok(())
}

/// CR 709.4b vs CR 202.3d + CR 709.3a + CR 709.3c: how
/// `ChooseFromZoneConstraint::TotalManaValue` reads each candidate's mana
/// value. Off-stack card selections (CR 709.4b) use the combined off-stack mana
/// value; spell-copy casts (CR 202.3d + CR 709.3c) evaluate against prospective
/// castable spell faces via `casting::resolution_spell_face_mana_values`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TotalManaValueReading {
    OffStackCard,
    CastSpellFace,
}

fn continuation_chain_contains_cast_copy_of_card(chain: &ResolvedAbility) -> bool {
    let mut cursor = Some(chain);
    while let Some(node) = cursor {
        if matches!(node.effect, Effect::CastCopyOfCard { .. }) {
            return true;
        }
        cursor = node.sub_ability.as_deref();
    }
    false
}

pub(crate) fn choose_from_zone_total_mv_reading(state: &GameState) -> TotalManaValueReading {
    if state
        .active_ability_continuation()
        .is_some_and(|cont| continuation_chain_contains_cast_copy_of_card(&cont.chain))
    {
        TotalManaValueReading::CastSpellFace
    } else {
        TotalManaValueReading::OffStackCard
    }
}

pub fn selection_satisfies_constraint(
    state: &GameState,
    chosen: &[ObjectId],
    constraint: Option<&ChooseFromZoneConstraint>,
) -> bool {
    selection_satisfies_constraint_with_mv_reading(
        state,
        chosen,
        constraint,
        TotalManaValueReading::OffStackCard,
    )
}

pub(crate) fn selection_satisfies_constraint_with_mv_reading(
    state: &GameState,
    chosen: &[ObjectId],
    constraint: Option<&ChooseFromZoneConstraint>,
    mv_reading: TotalManaValueReading,
) -> bool {
    match constraint {
        None => true,
        Some(ChooseFromZoneConstraint::MatchEachFilter { filters }) => {
            crate::game::effects::search_library::selection_matches_each_filter(
                state, chosen, filters,
            )
        }
        Some(ChooseFromZoneConstraint::DistinctCardTypes { categories }) => {
            selected_cards_cover_distinct_card_types(state, chosen, categories)
        }
        Some(ChooseFromZoneConstraint::SharesQualities {
            qualities,
            relation,
        }) => qualities.iter().all(|quality| {
            let sets = chosen
                .iter()
                .map(|id| {
                    state.objects.get(id).map(|object| {
                        crate::game::filter::object_shared_quality_values_public(
                            object,
                            quality,
                            &state.all_creature_types,
                        )
                    })
                })
                .collect::<Option<Vec<_>>>();
            sets.is_some_and(|sets| {
                crate::game::filter::chosen_quality_sets_satisfy_relation(&sets, quality, *relation)
            })
        }),
        Some(ChooseFromZoneConstraint::TotalManaValue { comparator, value }) => {
            match mv_reading {
                TotalManaValueReading::OffStackCard => {
                    // CR 202.3 + CR 709.4b + CR 608.2d: validate the whole set
                    // using off-stack mana value before moving any card.
                    let total = chosen.iter().try_fold(0_i32, |total, id| {
                        let mana_value =
                            i32::try_from(state.objects.get(id)?.effective_mana_value()).ok()?;
                        total.checked_add(mana_value)
                    });
                    total.is_some_and(|total| comparator.evaluate(total, *value))
                }
                TotalManaValueReading::CastSpellFace => {
                    // CR 202.3d + CR 709.3a + CR 709.3c + CR 716.2b + CR 716.3a:
                    // for spell copies cast onto the stack, each card
                    // contributes the mana value of one of its castable spell
                    // faces, never the combined off-stack split-card total.
                    let mut per_card_faces = Vec::with_capacity(chosen.len());
                    for id in chosen {
                        let faces =
                            crate::game::casting::resolution_spell_face_mana_values(state, *id);
                        if faces.is_empty() {
                            return false;
                        }
                        per_card_faces.push(faces);
                    }
                    total_mana_value_faces_satisfy(
                        per_card_faces.iter().map(Vec::as_slice),
                        *comparator,
                        *value,
                    )
                }
            }
        }
    }
}

/// CR 202.3d + CR 709.3a + CR 709.3c + CR 716.3a + CR 721.3a: Single arithmetic
/// authority deciding whether there exists a choice of one castable spell face
/// per selected card whose summed mana value satisfies `comparator` against
/// `value`. Shared by live submission validation
/// ([`selection_satisfies_constraint_with_mv_reading`]) and prompt-scoped
/// candidate enumeration ([`PreparedChooseFromZoneConstraint`]).
fn total_mana_value_faces_satisfy<'a>(
    per_card_faces: impl IntoIterator<Item = &'a [u32]>,
    comparator: crate::types::ability::Comparator,
    value: i32,
) -> bool {
    use crate::types::ability::Comparator;
    match comparator {
        Comparator::LE | Comparator::LT => {
            let min_sum = per_card_faces.into_iter().try_fold(0_i32, |total, faces| {
                let min_mv = faces.iter().copied().reduce(Ord::min)?;
                let mv = i32::try_from(min_mv).ok()?;
                total.checked_add(mv)
            });
            min_sum.is_some_and(|sum| comparator.evaluate(sum, value))
        }
        Comparator::GE | Comparator::GT => {
            let max_sum = per_card_faces.into_iter().try_fold(0_i32, |total, faces| {
                let max_mv = faces.iter().copied().reduce(Ord::max)?;
                let mv = i32::try_from(max_mv).ok()?;
                total.checked_add(mv)
            });
            max_sum.is_some_and(|sum| comparator.evaluate(sum, value))
        }
        Comparator::EQ | Comparator::NE => {
            let mut reachable = vec![0_i32];
            for faces in per_card_faces {
                let mut next = Vec::new();
                for &acc in &reachable {
                    for &face_mv in faces {
                        if let Ok(mv) = i32::try_from(face_mv) {
                            if let Some(sum) = acc.checked_add(mv) {
                                next.push(sum);
                            }
                        }
                    }
                }
                next.sort_unstable();
                next.dedup();
                reachable = next;
                if reachable.is_empty() {
                    return false;
                }
            }
            reachable
                .into_iter()
                .any(|sum| comparator.evaluate(sum, value))
        }
    }
}

/// Prompt-scoped precomputed view over a `ChooseFromZoneConstraint` for
/// candidate enumeration (`ai_support::candidates`).
///
/// When `constraint` is `TotalManaValue` under `TotalManaValueReading::CastSpellFace`,
/// precomputes `resolution_spell_face_mana_values` once per distinct card in the
/// enumerated pool (`O(n)` instead of `O(n * 2^n)` across subset enumeration).
/// Never stored on `GameState`; player submissions continue to validate live
/// via [`selection_satisfies_constraint_with_mv_reading`].
pub(crate) struct PreparedChooseFromZoneConstraint<'a> {
    constraint: &'a ChooseFromZoneConstraint,
    mv_reading: TotalManaValueReading,
    cast_spell_face_mvs: std::collections::HashMap<ObjectId, Vec<u32>>,
}

impl<'a> PreparedChooseFromZoneConstraint<'a> {
    pub(crate) fn new(
        state: &GameState,
        pool_cards: &[ObjectId],
        constraint: &'a ChooseFromZoneConstraint,
        mv_reading: TotalManaValueReading,
    ) -> Self {
        let mut cast_spell_face_mvs = std::collections::HashMap::new();
        if matches!(
            (constraint, mv_reading),
            (
                ChooseFromZoneConstraint::TotalManaValue { .. },
                TotalManaValueReading::CastSpellFace
            )
        ) {
            cast_spell_face_mvs.reserve(pool_cards.len());
            for &id in pool_cards {
                cast_spell_face_mvs.entry(id).or_insert_with(|| {
                    crate::game::casting::resolution_spell_face_mana_values(state, id)
                });
            }
        }
        Self {
            constraint,
            mv_reading,
            cast_spell_face_mvs,
        }
    }

    pub(crate) fn satisfies(&self, state: &GameState, chosen: &[ObjectId]) -> bool {
        match (self.constraint, self.mv_reading) {
            (
                ChooseFromZoneConstraint::TotalManaValue { comparator, value },
                TotalManaValueReading::CastSpellFace,
            ) => {
                let mut per_card_faces = Vec::with_capacity(chosen.len());
                for id in chosen {
                    let Some(faces) = self.cast_spell_face_mvs.get(id) else {
                        return false;
                    };
                    if faces.is_empty() {
                        return false;
                    }
                    per_card_faces.push(faces.as_slice());
                }
                total_mana_value_faces_satisfy(per_card_faces, *comparator, *value)
            }
            (
                ChooseFromZoneConstraint::TotalManaValue { .. },
                TotalManaValueReading::OffStackCard,
            )
            | (ChooseFromZoneConstraint::DistinctCardTypes { .. }, _)
            | (ChooseFromZoneConstraint::SharesQualities { .. }, _)
            | (ChooseFromZoneConstraint::MatchEachFilter { .. }, _) => {
                selection_satisfies_constraint_with_mv_reading(
                    state,
                    chosen,
                    Some(self.constraint),
                    self.mv_reading,
                )
            }
        }
    }
}

/// CR 205.2a + CR 300.1: Returns true iff the given objects' card-type lists
/// admit an injective assignment to distinct card types in `categories`.
/// Multi-type objects (e.g. an Artifact Creature) may satisfy any one of their
/// card types. Shared by `ChooseFromZoneConstraint::DistinctCardTypes` and
/// `TargetSelectionConstraint::DistinctCardTypes`.
pub(crate) fn objects_cover_distinct_card_types<'a>(
    object_core_types: impl IntoIterator<Item = &'a [CoreType]>,
    categories: &[CoreType],
) -> bool {
    let mut card_options: Vec<Vec<usize>> = Vec::new();
    for core_types in object_core_types {
        if card_options.len() >= categories.len() {
            return false;
        }
        let matching: Vec<usize> = categories
            .iter()
            .enumerate()
            .filter_map(|(idx, category)| core_types.contains(category).then_some(idx))
            .collect();
        if matching.is_empty() {
            return false;
        }
        card_options.push(matching);
    }
    if card_options.is_empty() {
        return true;
    }

    card_options.sort_by_key(Vec::len);
    let mut used = vec![false; categories.len()];
    assign_distinct_categories(&card_options, &mut used, 0)
}

fn selected_cards_cover_distinct_card_types(
    state: &GameState,
    chosen: &[ObjectId],
    categories: &[CoreType],
) -> bool {
    let Some(core_types) = chosen
        .iter()
        .map(|id| {
            state
                .objects
                .get(id)
                .map(|obj| obj.card_types.core_types.as_slice())
        })
        .collect::<Option<Vec<_>>>()
    else {
        return false;
    };
    objects_cover_distinct_card_types(core_types, categories)
}

fn assign_distinct_categories(card_options: &[Vec<usize>], used: &mut [bool], idx: usize) -> bool {
    if idx == card_options.len() {
        return true;
    }
    for &category_idx in &card_options[idx] {
        if used[category_idx] {
            continue;
        }
        used[category_idx] = true;
        if assign_distinct_categories(card_options, used, idx + 1) {
            return true;
        }
        used[category_idx] = false;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::object_reads::Reader;
    use crate::game::zones::create_object;
    use crate::types::ability::{Chooser, TypeFilter, TypedFilter};
    use crate::types::counter::CounterType;
    use crate::types::identifiers::{CardId, TrackedSetId};
    use crate::types::zones::Zone;

    #[test]
    fn total_mana_value_constraint_validates_whole_set_and_missing_ids() {
        let mut state = GameState::new_two_player(42);
        let ids: Vec<_> = [4, 6, 2, 0]
            .into_iter()
            .map(|value| {
                let id = create_object(
                    &mut state,
                    CardId(u64::from(value)),
                    PlayerId(0),
                    format!("Mana value {value}"),
                    Zone::Graveyard,
                );
                state.objects.get_mut(&id).unwrap().mana_cost =
                    crate::types::mana::ManaCost::generic(value);
                id
            })
            .collect();
        let constraint = ChooseFromZoneConstraint::TotalManaValue {
            comparator: crate::types::ability::Comparator::LE,
            value: 6,
        };
        // CR 202.3 + CR 608.2d: validate totals, including zero and missing IDs.
        assert!(selection_satisfies_constraint(
            &state,
            &[ids[0], ids[2]],
            Some(&constraint)
        ));
        assert!(!selection_satisfies_constraint(
            &state,
            &[ids[0], ids[1]],
            Some(&constraint)
        ));
        assert!(selection_satisfies_constraint(
            &state,
            &[ids[1], ids[3]],
            Some(&constraint)
        ));
        assert!(selection_satisfies_constraint(
            &state,
            &[],
            Some(&constraint)
        ));
        assert!(!selection_satisfies_constraint(
            &state,
            &[ObjectId(u64::MAX)],
            Some(&constraint)
        ));
        // CR 202.3e: X contributes zero off the stack, including graveyard picks.
        state.objects.get_mut(&ids[3]).unwrap().mana_cost = crate::types::mana::ManaCost::Cost {
            generic: 0,
            shards: vec![crate::types::mana::ManaCostShard::X],
        };
        assert!(selection_satisfies_constraint(
            &state,
            &[ids[1], ids[3]],
            Some(&constraint)
        ));
    }

    #[test]
    fn total_mana_value_split_card_distinguishes_off_stack_from_cast_spell_face() {
        use crate::game::game_object::BackFaceData;
        use crate::types::ability::{Comparator, QuantityExpr};
        use crate::types::card::LayoutKind;
        use crate::types::mana::{ManaCost, ManaCostShard};

        let mut state = GameState::new_two_player(42);
        let hedron = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Hedron Archive".to_string(),
            Zone::Exile,
        );
        {
            let obj = state.objects.get_mut(&hedron).unwrap();
            obj.card_types.core_types.push(CoreType::Artifact);
            obj.mana_cost = ManaCost::generic(4);
        }
        let divination = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Divination".to_string(),
            Zone::Exile,
        );
        {
            let obj = state.objects.get_mut(&divination).unwrap();
            obj.card_types.core_types.push(CoreType::Sorcery);
            obj.mana_cost = ManaCost::Cost {
                generic: 2,
                shards: vec![ManaCostShard::Blue],
            };
        }
        // Fire // Ice: Fire ({1}{R}, MV 2) // Ice ({1}{U}, MV 2), combined off-stack MV 4.
        let fire_ice = create_object(
            &mut state,
            CardId(3),
            PlayerId(0),
            "Fire".to_string(),
            Zone::Exile,
        );
        {
            let obj = state.objects.get_mut(&fire_ice).unwrap();
            obj.card_types.core_types.push(CoreType::Instant);
            obj.mana_cost = ManaCost::Cost {
                generic: 1,
                shards: vec![ManaCostShard::Red],
            };
            obj.back_face = Some(BackFaceData {
                name: "Ice".to_string(),
                mana_cost: ManaCost::Cost {
                    generic: 1,
                    shards: vec![ManaCostShard::Blue],
                },
                card_types: crate::types::card_type::CardType {
                    supertypes: Vec::new(),
                    core_types: vec![CoreType::Instant],
                    subtypes: Vec::new(),
                },
                layout_kind: Some(LayoutKind::Split),
                ..Default::default()
            });
        }
        let constraint = ChooseFromZoneConstraint::TotalManaValue {
            comparator: Comparator::LE,
            value: 6,
        };

        // CR 709.4b: Off-stack combined MV is 4 + 4 = 8 > 6.
        assert!(!selection_satisfies_constraint_with_mv_reading(
            &state,
            &[hedron, fire_ice],
            Some(&constraint),
            TotalManaValueReading::OffStackCard,
        ));
        // CR 202.3d + CR 709.3c: Cast spell face MV is 4 + 2 = 6 <= 6.
        assert!(selection_satisfies_constraint_with_mv_reading(
            &state,
            &[hedron, fire_ice],
            Some(&constraint),
            TotalManaValueReading::CastSpellFace,
        ));
        // Over-budget under both readings (4 + 3 = 7 > 6).
        assert!(!selection_satisfies_constraint_with_mv_reading(
            &state,
            &[hedron, divination],
            Some(&constraint),
            TotalManaValueReading::OffStackCard,
        ));
        assert!(!selection_satisfies_constraint_with_mv_reading(
            &state,
            &[hedron, divination],
            Some(&constraint),
            TotalManaValueReading::CastSpellFace,
        ));

        // Continuation chain walk detects CastCopyOfCard at both head and nested sub_ability.
        assert_eq!(
            choose_from_zone_total_mv_reading(&state),
            TotalManaValueReading::OffStackCard
        );
        let cast_copy = ResolvedAbility::new(
            Effect::CastCopyOfCard {
                target: TargetFilter::None,
                cost: ManaCost::zero(),
                count: None,
                constraint: Some(constraint.clone()),
            },
            Vec::new(),
            hedron,
            PlayerId(0),
        );
        assert!(continuation_chain_contains_cast_copy_of_card(&cast_copy));
        let wrapped = ResolvedAbility::new(
            Effect::Draw {
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Controller,
            },
            Vec::new(),
            hedron,
            PlayerId(0),
        )
        .sub_ability(cast_copy);
        assert!(continuation_chain_contains_cast_copy_of_card(&wrapped));
        super::super::append_to_pending_continuation(&mut state, Some(Box::new(wrapped)));
        assert_eq!(
            choose_from_zone_total_mv_reading(&state),
            TotalManaValueReading::CastSpellFace
        );
    }

    #[test]
    fn prepared_choose_from_zone_constraint_matches_live_validator_across_all_comparators() {
        use crate::game::game_object::BackFaceData;
        use crate::types::ability::Comparator;
        use crate::types::card::LayoutKind;
        use crate::types::mana::{ManaCost, ManaCostShard};

        let mut state = GameState::new_two_player(77);
        // Hedron Archive ({4}, MV 4)
        let hedron = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Hedron Archive".to_string(),
            Zone::Exile,
        );
        {
            let obj = state.objects.get_mut(&hedron).unwrap();
            obj.card_types.core_types.push(CoreType::Artifact);
            obj.mana_cost = ManaCost::generic(4);
        }
        // Fire // Ice ({1}{R} MV 2 // {1}{U} MV 2)
        let fire_ice = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Fire".to_string(),
            Zone::Exile,
        );
        {
            let obj = state.objects.get_mut(&fire_ice).unwrap();
            obj.card_types.core_types.push(CoreType::Instant);
            obj.mana_cost = ManaCost::Cost {
                generic: 1,
                shards: vec![ManaCostShard::Red],
            };
            obj.back_face = Some(BackFaceData {
                name: "Ice".to_string(),
                mana_cost: ManaCost::Cost {
                    generic: 1,
                    shards: vec![ManaCostShard::Blue],
                },
                card_types: crate::types::card_type::CardType {
                    supertypes: Vec::new(),
                    core_types: vec![CoreType::Instant],
                    subtypes: Vec::new(),
                },
                layout_kind: Some(LayoutKind::Split),
                ..Default::default()
            });
        }
        // Beanstalk Giant // Fertile Footsteps ({6}{G} MV 7 // {2}{G} MV 3)
        let beanstalk = create_object(
            &mut state,
            CardId(3),
            PlayerId(0),
            "Beanstalk Giant".to_string(),
            Zone::Exile,
        );
        {
            let obj = state.objects.get_mut(&beanstalk).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.mana_cost = ManaCost::Cost {
                generic: 6,
                shards: vec![ManaCostShard::Green],
            };
            obj.back_face = Some(BackFaceData {
                name: "Fertile Footsteps".to_string(),
                mana_cost: ManaCost::Cost {
                    generic: 2,
                    shards: vec![ManaCostShard::Green],
                },
                card_types: crate::types::card_type::CardType {
                    supertypes: Vec::new(),
                    core_types: vec![CoreType::Sorcery],
                    subtypes: vec!["Adventure".to_string()],
                },
                layout_kind: Some(LayoutKind::Adventure),
                ..Default::default()
            });
        }

        let pool = [hedron, fire_ice, beanstalk];
        let subsets: Vec<Vec<ObjectId>> = (0usize..(1 << pool.len()))
            .map(|mask| {
                pool.iter()
                    .enumerate()
                    .filter_map(|(i, &id)| ((mask & (1 << i)) != 0).then_some(id))
                    .collect()
            })
            .collect();

        for comparator in [
            Comparator::LE,
            Comparator::LT,
            Comparator::GE,
            Comparator::GT,
            Comparator::EQ,
            Comparator::NE,
        ] {
            for value in [0, 3, 5, 6, 7, 9, 13] {
                let constraint = ChooseFromZoneConstraint::TotalManaValue { comparator, value };
                let prepared = PreparedChooseFromZoneConstraint::new(
                    &state,
                    &pool,
                    &constraint,
                    TotalManaValueReading::CastSpellFace,
                );
                for subset in &subsets {
                    assert_eq!(
                        prepared.satisfies(&state, subset),
                        selection_satisfies_constraint_with_mv_reading(
                            &state,
                            subset,
                            Some(&constraint),
                            TotalManaValueReading::CastSpellFace,
                        ),
                        "mismatch for comparator={comparator:?} value={value} subset={subset:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn total_mana_value_constraint_tagged_serde_and_existing_form_decode() {
        let constraint = ChooseFromZoneConstraint::TotalManaValue {
            comparator: crate::types::ability::Comparator::LE,
            value: 6,
        };
        let json = serde_json::to_value(&constraint).unwrap();
        assert_eq!(
            json,
            serde_json::json!({"type":"TotalManaValue", "comparator":"LE", "value":6})
        );
        assert_eq!(
            serde_json::from_value::<ChooseFromZoneConstraint>(json).unwrap(),
            constraint
        );
        assert_eq!(
            serde_json::from_value::<ChooseFromZoneConstraint>(serde_json::json!({
                "type":"DistinctCardTypes", "categories":["Artifact","Creature"]
            }))
            .unwrap(),
            ChooseFromZoneConstraint::DistinctCardTypes {
                categories: vec![CoreType::Artifact, CoreType::Creature],
            }
        );
    }

    /// CR 608.2d + CR 205.2b: each chosen card claims its own slot.
    #[test]
    fn match_each_filter_assigns_one_card_per_slot() {
        let mut state = GameState::new_two_player(42);
        let mut make = |name: &str, types: &[CoreType]| {
            let card_id = CardId(state.next_object_id);
            let id = create_object(
                &mut state,
                card_id,
                PlayerId(0),
                name.to_string(),
                Zone::Library,
            );
            state.objects.get_mut(&id).unwrap().card_types.core_types = types.to_vec();
            id
        };
        let creature = make("Creature", &[CoreType::Creature]);
        let creature2 = make("Creature B", &[CoreType::Creature]);
        let land = make("Land", &[CoreType::Land]);
        let land2 = make("Land B", &[CoreType::Land]);
        let dual = make("Creature Land", &[CoreType::Land, CoreType::Creature]);
        let dual2 = make("Creature Land B", &[CoreType::Land, CoreType::Creature]);

        let slot = |filter: TypedFilter| TargetFilter::Typed(filter);
        let slots = ChooseFromZoneConstraint::MatchEachFilter {
            filters: vec![slot(TypedFilter::creature()), slot(TypedFilter::land())],
        };
        let legal = |chosen: &[ObjectId], constraint: &ChooseFromZoneConstraint| {
            selection_satisfies_constraint(&state, chosen, Some(constraint))
        };
        for chosen in [
            vec![],
            vec![creature],
            vec![land],
            vec![creature, land],
            vec![dual, land],
            vec![land, dual],
            vec![dual, creature],
            vec![creature, dual],
            vec![dual, dual2],
        ] {
            assert!(legal(&chosen, &slots), "{chosen:?}");
        }
        for chosen in [
            vec![creature, creature2],
            vec![land, land2],
            vec![dual, creature, land],
        ] {
            assert!(!legal(&chosen, &slots), "{chosen:?}");
        }

        // A repeated slot takes two, and `[creature or land, land]` needs
        // backtracking when the land is submitted first.
        let lands = ChooseFromZoneConstraint::MatchEachFilter {
            filters: vec![slot(TypedFilter::land()), slot(TypedFilter::land())],
        };
        assert!(legal(&[land, land2], &lands));
        let either = ChooseFromZoneConstraint::MatchEachFilter {
            filters: vec![
                TargetFilter::Or {
                    filters: vec![slot(TypedFilter::creature()), slot(TypedFilter::land())],
                },
                slot(TypedFilter::land()),
            ],
        };
        assert!(legal(&[land, creature], &either));
        assert!(!legal(&[creature, creature2], &either));
    }

    /// Older saved constraints still load, the new tag round-trips, and an
    /// unknown tag is an error.
    #[test]
    fn match_each_filter_serde_is_additive() {
        let old = serde_json::json!({ "type": "DistinctCardTypes", "categories": ["Land"] });
        assert_eq!(
            serde_json::from_value::<ChooseFromZoneConstraint>(old).unwrap(),
            ChooseFromZoneConstraint::DistinctCardTypes {
                categories: vec![CoreType::Land],
            }
        );
        let slots = ChooseFromZoneConstraint::MatchEachFilter {
            filters: vec![TargetFilter::Typed(TypedFilter::land())],
        };
        let value = serde_json::to_value(&slots).unwrap();
        assert_eq!(value["type"], "MatchEachFilter");
        assert_eq!(
            serde_json::from_value::<ChooseFromZoneConstraint>(value).unwrap(),
            slots
        );
        assert!(serde_json::from_value::<ChooseFromZoneConstraint>(
            serde_json::json!({ "type": "NoSuchConstraint" })
        )
        .is_err());
    }

    /// Regression: `ChooseFromZoneConstraint` must serialize internally tagged
    /// (`{ "type": "DistinctCardTypes", ... }`) so the frontend `CardChoiceModal`
    /// confirm gate — which discriminates on `constraint.type` — can recognize the
    /// constraint. The default external representation left `type` undefined and
    /// permanently disabled the confirm button (e.g. Atraxa, Grand Unifier).
    #[test]
    fn distinct_card_types_constraint_is_internally_tagged() {
        let constraint = ChooseFromZoneConstraint::DistinctCardTypes {
            categories: vec![CoreType::Creature, CoreType::Land],
        };
        let value = serde_json::to_value(&constraint).unwrap();
        assert_eq!(value["type"], "DistinctCardTypes");
        assert_eq!(value["categories"][0], "Creature");
        assert_eq!(value["categories"][1], "Land");
        // Round-trips back to an equal value.
        let back: ChooseFromZoneConstraint = serde_json::from_value(value).unwrap();
        assert_eq!(back, constraint);
    }

    /// CR 608.2 + CR 702.62b + CR 122.1: Amy Pond's combat-damage trigger
    /// ("choose a suspended card you own and remove that many time counters from
    /// it") must resolve `that many` to the combat damage AFTER the interactive
    /// `ChooseFromZone` pause, removing the counters from the CHOSEN card. This is
    /// the deliverable proof: without the `ResolvingTriggerContext` save/restore
    /// the `EventContextAmount` continuation reads `None` → removes 0; without the
    /// §D anaphor rebind the counters strip off Amy instead of the chosen card.
    fn amy_pond_setup(
        time_counters: u32,
        combat_damage: u32,
    ) -> (crate::game::scenario::GameRunner, ObjectId, ObjectId) {
        use crate::game::scenario::GameScenario;
        use crate::game::triggers::process_triggers;
        use crate::types::events::GameEvent;
        use crate::types::keywords::Keyword;
        use crate::types::mana::ManaCost;

        let mut scenario = GameScenario::new();
        scenario.at_phase(crate::types::phase::Phase::CombatDamage);
        let amy = scenario
            .add_creature(PlayerId(0), "Amy Pond", 2, 2)
            .from_oracle_text(
                "Whenever ~ deals combat damage to a player, choose a suspended card \
                 you own and remove that many time counters from it.",
            )
            .id();
        let mut runner = scenario.build();
        let suspended;
        {
            let state = runner.state_mut();
            state.active_player = PlayerId(0);

            // A suspended card you own in exile with `time_counters` time counters.
            suspended = create_object(
                state,
                CardId(900),
                PlayerId(0),
                "Suspended Spell".to_string(),
                Zone::Exile,
            );
            let obj = state.objects.get_mut(&suspended).unwrap();
            let suspend_kw = Keyword::Suspend {
                count: crate::types::keywords::SuspendCount::Fixed(time_counters),
                cost: ManaCost::generic(2),
            };
            // CR 702.62b: off-battlefield keyword queries read `base_keywords`
            // (the printed face), so the suspended card must carry Suspend there.
            obj.keywords.push(suspend_kw.clone());
            obj.base_keywords.push(suspend_kw);
            obj.counters_mut(Reader::Outside)
                .insert(CounterType::Time, time_counters);
            obj.card_types.core_types.push(CoreType::Sorcery);
            obj.base_card_types.core_types.push(CoreType::Sorcery);

            // Amy deals `combat_damage` combat damage to a player → trigger fires.
            // A SelfRef `DamageDone` trigger listens on the per-source
            // `DamageDealt` event (CR 510.2), not the aggregate
            // `CombatDamageDealtToPlayer` (which is for non-SelfRef observers).
            let event = GameEvent::DamageDealt {
                damage_batch_id: Default::default(),
                source_id: amy,
                target: TargetRef::Player(PlayerId(1)),
                amount: combat_damage,
                is_combat: true,
                excess: 0,
                source_incarnation: None,
                target_incarnation: None,
            };
            process_triggers(state, std::slice::from_ref(&event));
            crate::game::stack::resolve_top(state, &mut Vec::new());
        }
        (runner, amy, suspended)
    }

    #[test]
    fn amy_pond_removes_combat_damage_time_counters_from_chosen_card_after_pause() {
        use crate::types::actions::GameAction;

        let (mut runner, amy, suspended) = amy_pond_setup(3, 2);

        // The trigger paused on the interactive ChooseFromZone, and the resolving
        // trigger context was captured for the EventContextAmount continuation.
        assert!(
            matches!(
                runner.state().waiting_for,
                WaitingFor::ChooseFromZoneChoice { .. }
            ),
            "expected ChooseFromZoneChoice pause, got {:?}",
            runner.state().waiting_for
        );
        assert!(
            runner
                .state()
                .active_ability_continuation_frame()
                .map(|frame| &frame.choose_zone_trigger_context)
                .or_else(|| {
                    runner
                        .state()
                        .resolution_stack
                        .active_predecessor()
                        .and_then(|frame| match frame {
                            crate::types::resolution::ResolutionFrame::AbilityContinuation(
                                frame,
                            ) => Some(&frame.choose_zone_trigger_context),
                            _ => None,
                        })
                })
                .and_then(Option::as_ref)
                .is_some(),
            "the resolving trigger context must be captured across the pause"
        );

        crate::game::engine::apply(
            runner.state_mut(),
            PlayerId(0),
            GameAction::SelectCards {
                cards: vec![suspended],
            },
        )
        .expect("selecting the suspended card must succeed");

        // EventContextAmount = 2 combat damage → 3 - 2 = 1 left on the CHOSEN card.
        // `== 1` rejects a spurious batched `match_count` of 1 (which would leave 2)
        // and proves the §D rebinding put the counters on the chosen card, not Amy.
        assert_eq!(
            runner.state().objects[&suspended]
                .counters(Reader::Outside)
                .get(&CounterType::Time)
                .copied()
                .unwrap_or(0),
            1,
            "removed exactly the combat-damage amount (2) from the chosen card"
        );
        assert_eq!(
            runner.state().objects[&amy]
                .counters(Reader::Outside)
                .get(&CounterType::Time)
                .copied()
                .unwrap_or(0),
            0,
            "Amy Pond's own counters are untouched"
        );
        assert!(
            runner
                .state()
                .active_ability_continuation_frame()
                .and_then(|frame| frame.choose_zone_trigger_context.as_ref())
                .is_none(),
            "the stash is consumed exactly once"
        );
    }

    #[test]
    fn amy_pond_removes_all_time_counters_when_damage_equals_counters() {
        use crate::types::actions::GameAction;

        let (mut runner, _amy, suspended) = amy_pond_setup(2, 2);
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::ChooseFromZoneChoice { .. }
        ));

        crate::game::engine::apply(
            runner.state_mut(),
            PlayerId(0),
            GameAction::SelectCards {
                cards: vec![suspended],
            },
        )
        .expect("selecting the suspended card must succeed");

        // EventContextAmount = 2 → removes the last 2 of 2 time counters → 0 left
        // (CR 702.62a free-cast on last-counter removal is existing behavior).
        assert_eq!(
            runner.state().objects[&suspended]
                .counters(Reader::Outside)
                .get(&CounterType::Time)
                .copied()
                .unwrap_or(0),
            0,
            "all time counters removed when damage equals the counter count"
        );
    }

    /// CR 108.2 + CR 109.1 + CR 723.3c: choosing among the cards the
    /// controller owns in exile offers the real cards only. A non-card copy of
    /// a card (the CR 723.3c retained prepare copy's shape: `is_copy`, not a
    /// token, an Instant owned by P0) in the same exile is not offered.
    #[test]
    fn exile_card_population_choose_from_owned_exile_offers_only_cards() {
        let mut state = GameState::new_two_player(42);
        let mut exiled = Vec::new();
        for (card, name) in [(1, "Exiled A"), (2, "Exiled B"), (3, "Retained Copy")] {
            let id = create_object(
                &mut state,
                CardId(card),
                PlayerId(0),
                name.to_string(),
                Zone::Exile,
            );
            state
                .objects
                .get_mut(&id)
                .unwrap()
                .card_types
                .core_types
                .push(CoreType::Instant);
            exiled.push(id);
        }
        let (a, b, copy) = (exiled[0], exiled[1], exiled[2]);
        state.objects.get_mut(&copy).unwrap().is_copy = true;
        assert!(state.exile.contains(&copy));

        let ability = ResolvedAbility::new(
            Effect::ChooseFromZone {
                count: 1,
                zone: Zone::Exile,
                additional_zones: Vec::new(),
                zone_owner: ZoneOwner::Controller,
                filter: Some(TargetFilter::Typed(TypedFilter::new(TypeFilter::Instant))),
                chooser: Chooser::Controller.into(),
                candidate_source: crate::types::ability::ZoneChoiceCandidateSource::Direct,
                reciprocal_role: None,
                gather_role: None,
                up_to: false,
                constraint: None,
                selection: crate::types::ability::CardSelectionMode::Chosen,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        resolve(&mut state, &ability, &mut Vec::new()).unwrap();

        match &state.waiting_for {
            WaitingFor::ChooseFromZoneChoice { cards, .. } => {
                let mut offered = cards.clone();
                offered.sort_by_key(|id| id.0);
                assert_eq!(offered, vec![a, b], "the copy {copy:?} is not offered");
            }
            other => panic!("Expected ChooseFromZoneChoice, got {other:?}"),
        }
    }

    #[test]
    fn resolve_with_controller_chooser() {
        let mut state = GameState::new_two_player(42);
        let card1 = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Card A".to_string(),
            Zone::Exile,
        );
        let card2 = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Card B".to_string(),
            Zone::Exile,
        );

        // Simulate tracked set from parent ChangeZone
        state
            .tracked_object_sets
            .insert(TrackedSetId(1), vec![card1, card2]);
        state.next_tracked_set_id = 2;

        let ability = ResolvedAbility::new(
            Effect::ChooseFromZone {
                count: 1,
                zone: Zone::Exile,
                additional_zones: Vec::new(),
                zone_owner: ZoneOwner::Controller,
                filter: None,
                chooser: Chooser::Controller.into(),
                candidate_source: crate::types::ability::ZoneChoiceCandidateSource::Legacy,
                reciprocal_role: None,
                gather_role: None,
                up_to: false,
                constraint: None,
                selection: crate::types::ability::CardSelectionMode::Chosen,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        match &state.waiting_for {
            WaitingFor::ChooseFromZoneChoice {
                player,
                cards,
                count,
                up_to,
                constraint,
                ..
            } => {
                assert_eq!(*player, PlayerId(0), "Controller should be the chooser");
                assert_eq!(cards.len(), 2);
                assert_eq!(*count, 1);
                assert!(!up_to);
                assert!(constraint.is_none());
            }
            other => panic!("Expected ChooseFromZoneChoice, got {:?}", other),
        }
    }

    /// CR 400.1 + CR 607.2a: `ZoneOwner::AllOwners` scans a shared zone across
    /// EVERY owner and lets the `TargetFilter` perform all scoping — the
    /// per-owner gate in `object_ids_in_player_zone` is bypassed. Building-block
    /// proof for the category "membership is defined by the filter, not by
    /// ownership" (Koh, the Face Stealer: a creature card exiled with Koh, where
    /// Koh typically exiles *opponents'* creatures).
    ///
    /// Discriminating on two axes: (1) an opponent-owned linked card MUST be
    /// offered under `AllOwners` but is DROPPED under the old `Controller` scope
    /// (the bug); (2) an opponent-owned *unlinked* exiled card must be excluded,
    /// proving `AllOwners` does not over-collect — the `ExiledBySource` filter
    /// still narrows the whole-zone scan.
    #[test]
    fn all_owners_scope_enumerates_exile_across_owners() {
        let mut state = GameState::new_two_player(42);

        // The linked-exile source (a Koh-like permanent under the controller).
        let source = create_object(
            &mut state,
            CardId(500),
            PlayerId(0),
            "Koh-like Source".to_string(),
            Zone::Battlefield,
        );

        // Two creature cards in the SHARED exile zone (CR 400.1), owned by
        // different players, both linked to `source` (CR 607.2a).
        let mine = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "My Exiled Face".to_string(),
            Zone::Exile,
        );
        let theirs = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Opponent Exiled Face".to_string(),
            Zone::Exile,
        );
        // An opponent-owned exiled card NOT linked to the source — the filter
        // must exclude it even though `AllOwners` scans the whole zone.
        let unlinked = create_object(
            &mut state,
            CardId(3),
            PlayerId(1),
            "Unlinked Exiled Card".to_string(),
            Zone::Exile,
        );
        crate::game::exile_links::push_tracked_by_source(&mut state, mine, source);
        crate::game::exile_links::push_tracked_by_source(&mut state, theirs, source);

        let ability = ResolvedAbility::new(
            Effect::ChooseFromZone {
                count: 1,
                zone: Zone::Exile,
                additional_zones: Vec::new(),
                zone_owner: ZoneOwner::AllOwners,
                filter: Some(TargetFilter::ExiledBySource),
                chooser: Chooser::Controller.into(),
                candidate_source: crate::types::ability::ZoneChoiceCandidateSource::Legacy,
                reciprocal_role: None,
                gather_role: None,
                up_to: false,
                constraint: None,
                selection: crate::types::ability::CardSelectionMode::Chosen,
            },
            vec![],
            source,
            PlayerId(0),
        );
        let filter = TargetFilter::ExiledBySource;

        // AllOwners: BOTH owners' linked cards are offered; the unlinked card is
        // filtered out. The opponent-owned card present here is the fix.
        let all = collect_direct_zone_cards(
            &state,
            &ability,
            Zone::Exile,
            &[],
            ZoneOwner::AllOwners,
            Some(&filter),
        )
        .expect("AllOwners enumerates without routing through a single-owner resolver");
        assert!(
            all.contains(&mine),
            "AllOwners offers the controller's own exiled card"
        );
        assert!(
            all.contains(&theirs),
            "AllOwners offers the OPPONENT-owned exiled card {theirs:?} (the fix)"
        );
        assert!(
            !all.contains(&unlinked),
            "AllOwners excludes the unlinked exiled card {unlinked:?} — the filter still scopes"
        );
        assert_eq!(
            all.len(),
            2,
            "exactly the two linked cards regardless of owner, got {all:?}"
        );

        // Controller (the old scope): the owner gate drops the opponent-owned
        // linked card, leaving only the controller's own — exactly the bug that
        // `AllOwners` fixes. Asserted so a regression into owner-gating fails.
        let controller_only = collect_direct_zone_cards(
            &state,
            &ability,
            Zone::Exile,
            &[],
            ZoneOwner::Controller,
            Some(&filter),
        )
        .expect("Controller scope resolves to a single owner");
        assert_eq!(
            controller_only,
            vec![mine],
            "Controller scope offers only the controller's own exiled card — \
             the opponent-owned linked card {theirs:?} is wrongly dropped"
        );
    }

    #[test]
    fn resolve_with_opponent_chooser() {
        let mut state = GameState::new_two_player(42);
        let card1 = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Card A".to_string(),
            Zone::Exile,
        );

        state
            .tracked_object_sets
            .insert(TrackedSetId(1), vec![card1]);
        state.next_tracked_set_id = 2;

        let ability = ResolvedAbility::new(
            Effect::ChooseFromZone {
                count: 1,
                zone: Zone::Exile,
                additional_zones: Vec::new(),
                zone_owner: ZoneOwner::Controller,
                filter: None,
                chooser: Chooser::Opponent.into(),
                candidate_source: crate::types::ability::ZoneChoiceCandidateSource::Legacy,
                reciprocal_role: None,
                gather_role: None,
                up_to: false,
                constraint: None,
                selection: crate::types::ability::CardSelectionMode::Chosen,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        match &state.waiting_for {
            WaitingFor::ChooseFromZoneChoice { player, count, .. } => {
                assert_eq!(*player, PlayerId(1), "Opponent should be the chooser");
                assert_eq!(*count, 1);
            }
            other => panic!("Expected ChooseFromZoneChoice, got {:?}", other),
        }
    }

    /// R4h — CR 608.2d: *"The player can't choose an option that's illegal or impossible."*
    /// The controller's pick of WHICH opponent chooses is a resolution-time choice, not a
    /// target (CR 115.10a), so a phased-out seat (the CR 702.26b MIRROR) and a departed one
    /// (CR 800.4 + CR 102.1) must both be absent from the published candidate list.
    ///
    /// FIVE SEATS, extending `resolve_with_opponent_chooser`'s construction rather than
    /// copying its board: on that row's two-player board the `candidates.len() >= 2` gate
    /// can never be met, so it publishes `ChooseFromZoneChoice` and never the
    /// `ChooseFromZoneOpponentChooser` this row asserts. That gate is also this row's
    /// REACH-GUARD — with fewer than two surviving opponents the resolver falls through to
    /// the non-prompting path and an exclusion-only assertion would pass vacuously.
    ///
    /// REVERT-PROBE: restore `players::opponents` at the candidate derivation ⇒ P1
    /// reappears ⇒ the total equality FAILS.
    #[test]
    fn opponent_chooser_offer_excludes_a_phased_out_opponent_and_still_offers_the_rest() {
        use crate::types::format::FormatConfig;

        let mut state = GameState::new(FormatConfig::standard(), 5, 42);
        let mut setup_events = Vec::new();

        // Setup anti-vacuity, asserted before anything is measured.
        let transitioned =
            crate::game::phasing::phase_out_player(&mut state, PlayerId(1), &mut setup_events);
        assert_eq!(
            transitioned,
            vec![PlayerId(1)],
            "phase_out_player must actually transition P1"
        );
        assert!(
            state.players[1].is_phased_out(),
            "P1 must read as phased out"
        );
        crate::game::elimination::eliminate_player(
            &mut state,
            PlayerId(2),
            crate::types::events::LossReason::Conceded,
            &mut setup_events,
        );
        assert!(state.players[2].is_eliminated, "P2 must read as eliminated");

        let card1 = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Card A".to_string(),
            Zone::Exile,
        );
        state
            .tracked_object_sets
            .insert(TrackedSetId(1), vec![card1]);
        state.next_tracked_set_id = 2;

        let ability = ResolvedAbility::new(
            Effect::ChooseFromZone {
                count: 1,
                zone: Zone::Exile,
                additional_zones: Vec::new(),
                zone_owner: ZoneOwner::Controller,
                filter: None,
                chooser: Chooser::Opponent.into(),
                candidate_source: crate::types::ability::ZoneChoiceCandidateSource::Legacy,
                reciprocal_role: None,
                gather_role: None,
                up_to: false,
                constraint: None,
                selection: crate::types::ability::CardSelectionMode::Chosen,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        match &state.waiting_for {
            WaitingFor::ChooseFromZoneOpponentChooser {
                player, candidates, ..
            } => {
                assert_eq!(*player, PlayerId(0), "the controller makes this pick");
                assert_eq!(
                    *candidates,
                    vec![PlayerId(3), PlayerId(4)],
                    "phased-out P1 and eliminated P2 are out; both valid opponents are in"
                );
            }
            other => panic!("Expected ChooseFromZoneOpponentChooser, got {other:?}"),
        }
    }

    #[test]
    fn resolve_with_targeted_opponent() {
        let mut state = GameState::new_two_player(42);
        let card1 = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Card A".to_string(),
            Zone::Exile,
        );

        state
            .tracked_object_sets
            .insert(TrackedSetId(1), vec![card1]);
        state.next_tracked_set_id = 2;

        // Simulate a targeted opponent (e.g., Gifts Ungiven targeting PlayerId(1))
        let ability = ResolvedAbility::new(
            Effect::ChooseFromZone {
                count: 1,
                zone: Zone::Exile,
                additional_zones: Vec::new(),
                zone_owner: ZoneOwner::Controller,
                filter: None,
                chooser: Chooser::Opponent.into(),
                candidate_source: crate::types::ability::ZoneChoiceCandidateSource::Legacy,
                reciprocal_role: None,
                gather_role: None,
                up_to: false,
                constraint: None,
                selection: crate::types::ability::CardSelectionMode::Chosen,
            },
            vec![TargetRef::Player(PlayerId(1))],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        match &state.waiting_for {
            WaitingFor::ChooseFromZoneChoice { player, .. } => {
                assert_eq!(
                    *player,
                    PlayerId(1),
                    "Targeted opponent should be the chooser"
                );
            }
            other => panic!("Expected ChooseFromZoneChoice, got {:?}", other),
        }
    }

    #[test]
    fn empty_tracked_set_skips_choice() {
        let mut state = GameState::new_two_player(42);

        let ability = ResolvedAbility::new(
            Effect::ChooseFromZone {
                count: 1,
                zone: Zone::Exile,
                additional_zones: Vec::new(),
                zone_owner: ZoneOwner::Controller,
                filter: None,
                chooser: Chooser::Opponent.into(),
                candidate_source: crate::types::ability::ZoneChoiceCandidateSource::Legacy,
                reciprocal_role: None,
                gather_role: None,
                up_to: false,
                constraint: None,
                selection: crate::types::ability::CardSelectionMode::Chosen,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        // Should not set ChooseFromZoneChoice — no cards to choose from
        assert!(
            !matches!(state.waiting_for, WaitingFor::ChooseFromZoneChoice { .. }),
            "Should skip choice when tracked set is empty"
        );
    }

    #[test]
    fn count_clamped_to_available_cards() {
        let mut state = GameState::new_two_player(42);
        let card1 = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Card A".to_string(),
            Zone::Exile,
        );

        state
            .tracked_object_sets
            .insert(TrackedSetId(1), vec![card1]);
        state.next_tracked_set_id = 2;

        // Request 3 but only 1 card available
        let ability = ResolvedAbility::new(
            Effect::ChooseFromZone {
                count: 3,
                zone: Zone::Exile,
                additional_zones: Vec::new(),
                zone_owner: ZoneOwner::Controller,
                filter: None,
                chooser: Chooser::Controller.into(),
                candidate_source: crate::types::ability::ZoneChoiceCandidateSource::Legacy,
                reciprocal_role: None,
                gather_role: None,
                up_to: false,
                constraint: None,
                selection: crate::types::ability::CardSelectionMode::Chosen,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        match &state.waiting_for {
            WaitingFor::ChooseFromZoneChoice { count, .. } => {
                assert_eq!(*count, 1, "Count should be clamped to available cards");
            }
            other => panic!("Expected ChooseFromZoneChoice, got {:?}", other),
        }
    }

    #[test]
    fn direct_zone_choice_filters_controller_hand() {
        let mut state = GameState::new_two_player(42);
        let creature = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Grizzly Bears".to_string(),
            Zone::Hand,
        );
        state
            .objects
            .get_mut(&creature)
            .unwrap()
            .card_types
            .core_types = vec![CoreType::Creature];
        let land = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Forest".to_string(),
            Zone::Hand,
        );
        state.objects.get_mut(&land).unwrap().card_types.core_types = vec![CoreType::Land];

        let ability = ResolvedAbility::new(
            Effect::ChooseFromZone {
                count: 1,
                zone: Zone::Hand,
                additional_zones: Vec::new(),
                zone_owner: ZoneOwner::Controller,
                filter: Some(TargetFilter::Typed(TypedFilter {
                    type_filters: vec![TypeFilter::Creature],
                    ..Default::default()
                })),
                chooser: Chooser::Controller.into(),
                candidate_source: crate::types::ability::ZoneChoiceCandidateSource::Legacy,
                reciprocal_role: None,
                gather_role: None,
                up_to: false,
                constraint: None,
                selection: crate::types::ability::CardSelectionMode::Chosen,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        match &state.waiting_for {
            WaitingFor::ChooseFromZoneChoice { cards, count, .. } => {
                assert_eq!(*cards, vec![creature]);
                assert_eq!(*count, 1);
            }
            other => panic!("Expected ChooseFromZoneChoice, got {:?}", other),
        }
    }

    #[test]
    fn direct_zone_choice_uses_targeted_players_zones() {
        let mut state = GameState::new_two_player(42);
        let graveyard_card = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Graveyard Card".to_string(),
            Zone::Graveyard,
        );
        let hand_card = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Hand Card".to_string(),
            Zone::Hand,
        );
        let controller_hand_card = create_object(
            &mut state,
            CardId(3),
            PlayerId(0),
            "Controller Hand Card".to_string(),
            Zone::Hand,
        );

        let ability = ResolvedAbility::new(
            Effect::ChooseFromZone {
                count: 1,
                zone: Zone::Graveyard,
                additional_zones: vec![Zone::Hand],
                zone_owner: ZoneOwner::TargetedPlayer,
                filter: None,
                chooser: Chooser::Controller.into(),
                candidate_source: crate::types::ability::ZoneChoiceCandidateSource::Legacy,
                reciprocal_role: None,
                gather_role: None,
                up_to: false,
                constraint: None,
                selection: crate::types::ability::CardSelectionMode::Chosen,
            },
            vec![TargetRef::Player(PlayerId(1))],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        match &state.waiting_for {
            WaitingFor::ChooseFromZoneChoice { cards, .. } => {
                assert_eq!(*cards, vec![graveyard_card, hand_card]);
                assert!(!cards.contains(&controller_hand_card));
            }
            other => panic!("Expected ChooseFromZoneChoice, got {:?}", other),
        }
    }

    #[test]
    fn direct_zone_choice_requires_targeted_player() {
        let mut state = GameState::new_two_player(42);
        let _card = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Hand Card".to_string(),
            Zone::Hand,
        );

        let ability = ResolvedAbility::new(
            Effect::ChooseFromZone {
                count: 1,
                zone: Zone::Hand,
                additional_zones: Vec::new(),
                zone_owner: ZoneOwner::TargetedPlayer,
                filter: None,
                chooser: Chooser::Controller.into(),
                candidate_source: crate::types::ability::ZoneChoiceCandidateSource::Legacy,
                reciprocal_role: None,
                gather_role: None,
                up_to: false,
                constraint: None,
                selection: crate::types::ability::CardSelectionMode::Chosen,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();

        let err = resolve(&mut state, &ability, &mut events).unwrap_err();
        assert!(
            matches!(err, EffectError::MissingParam(message) if message == "ChooseFromZone targeted player")
        );
    }

    #[test]
    fn distinct_card_type_constraint_accepts_valid_assignment() {
        let mut state = GameState::new_two_player(42);
        let artifact_creature = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Patchwork Automaton".to_string(),
            Zone::Library,
        );
        state
            .objects
            .get_mut(&artifact_creature)
            .unwrap()
            .card_types
            .core_types = vec![CoreType::Artifact, CoreType::Creature];
        let creature = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Elvish Mystic".to_string(),
            Zone::Library,
        );
        state
            .objects
            .get_mut(&creature)
            .unwrap()
            .card_types
            .core_types = vec![CoreType::Creature];

        assert!(selection_satisfies_constraint(
            &state,
            &[artifact_creature, creature],
            Some(&ChooseFromZoneConstraint::DistinctCardTypes {
                categories: vec![CoreType::Artifact, CoreType::Creature],
            }),
        ));
    }

    #[test]
    fn distinct_card_type_constraint_rejects_duplicate_assignment_only() {
        let mut state = GameState::new_two_player(42);
        let creature_a = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Elvish Mystic".to_string(),
            Zone::Library,
        );
        state
            .objects
            .get_mut(&creature_a)
            .unwrap()
            .card_types
            .core_types = vec![CoreType::Creature];
        let creature_b = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Llanowar Elves".to_string(),
            Zone::Library,
        );
        state
            .objects
            .get_mut(&creature_b)
            .unwrap()
            .card_types
            .core_types = vec![CoreType::Creature];

        assert!(!selection_satisfies_constraint(
            &state,
            &[creature_a, creature_b],
            Some(&ChooseFromZoneConstraint::DistinctCardTypes {
                categories: vec![CoreType::Artifact, CoreType::Creature],
            }),
        ));
    }

    /// End-to-end regression for Atraxa, Grand Unifier's ETB chain:
    /// RevealTop(10) → ChooseFromZone(DistinctCardTypes) must offer only the
    /// revealed library cards.
    #[test]
    fn atraxa_style_reveal_top_chain_offers_revealed_library_cards() {
        use super::super::resolve_ability_chain;
        use crate::types::ability::TargetFilter;

        let mut state = GameState::new_two_player(42);
        let source = create_object(
            &mut state,
            CardId(900),
            PlayerId(0),
            "Atraxa, Grand Unifier".to_string(),
            Zone::Battlefield,
        );

        let mut library_top = Vec::new();
        for i in 0..10 {
            let core_type = if i % 2 == 0 {
                CoreType::Creature
            } else {
                CoreType::Instant
            };
            let id = create_object(
                &mut state,
                CardId(i + 1),
                PlayerId(0),
                format!("Library Card {i}"),
                Zone::Library,
            );
            state.objects.get_mut(&id).unwrap().card_types.core_types = vec![core_type];
            library_top.push(id);
        }
        let _library_padding = create_object(
            &mut state,
            CardId(50),
            PlayerId(0),
            "Library Padding".to_string(),
            Zone::Library,
        );

        let stale_graveyard_card = create_object(
            &mut state,
            CardId(99),
            PlayerId(0),
            "Stale Graveyard Card".to_string(),
            Zone::Graveyard,
        );
        state
            .tracked_object_sets
            .insert(TrackedSetId(5), vec![stale_graveyard_card]);
        state.next_tracked_set_id = 6;

        let categories = vec![
            CoreType::Artifact,
            CoreType::Battle,
            CoreType::Creature,
            CoreType::Enchantment,
            CoreType::Instant,
            CoreType::Land,
            CoreType::Planeswalker,
            CoreType::Sorcery,
        ];
        let change_zone = Box::new(ResolvedAbility::new(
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
            source,
            PlayerId(0),
        ));
        let choose = ResolvedAbility {
            sub_ability: Some(change_zone),
            ..ResolvedAbility::new(
                Effect::ChooseFromZone {
                    count: categories.len() as u32,
                    zone: Zone::Library,
                    additional_zones: Vec::new(),
                    zone_owner: ZoneOwner::Controller,
                    filter: None,
                    chooser: Chooser::Controller.into(),
                    candidate_source: crate::types::ability::ZoneChoiceCandidateSource::Legacy,
                    reciprocal_role: None,
                    gather_role: None,
                    up_to: true,
                    constraint: Some(ChooseFromZoneConstraint::DistinctCardTypes { categories }),
                    selection: crate::types::ability::CardSelectionMode::Chosen,
                },
                vec![],
                source,
                PlayerId(0),
            )
        };
        let reveal = ResolvedAbility {
            sub_ability: Some(Box::new(choose)),
            ..ResolvedAbility::new(
                Effect::RevealTop {
                    player: TargetFilter::Controller,
                    count: 10,
                },
                vec![],
                source,
                PlayerId(0),
            )
        };

        let mut events = Vec::new();
        resolve_ability_chain(&mut state, &reveal, &mut events, 0).unwrap();

        match &state.waiting_for {
            WaitingFor::ChooseFromZoneChoice { cards, up_to, .. } => {
                assert!(up_to);
                assert_eq!(cards.len(), 10, "must offer exactly the ten revealed cards");
                for id in &library_top {
                    assert!(cards.contains(id), "missing revealed library card {id:?}");
                }
                assert!(
                    !cards.contains(&stale_graveyard_card),
                    "graveyard cards must never appear in the reveal-and-choose pool"
                );
                assert!(
                    !cards.contains(&_library_padding),
                    "cards below the reveal window must not be offered"
                );
            }
            other => panic!(
                "Expected ChooseFromZoneChoice after RevealTop, got {:?}",
                other
            ),
        }
    }

    /// CR 608.2c-d: an empty reveal is still the current resolution's
    /// authoritative set. Atraxa must not offer cards left over from an older
    /// reveal when its controller's library is empty.
    #[test]
    fn atraxa_style_empty_reveal_does_not_reuse_a_stale_tracked_set() {
        use super::super::resolve_ability_chain;
        use crate::types::ability::TargetFilter;

        let mut state = GameState::new_two_player(42);
        let source = create_object(
            &mut state,
            CardId(910),
            PlayerId(0),
            "Atraxa, Grand Unifier".to_string(),
            Zone::Battlefield,
        );
        let stale = create_object(
            &mut state,
            CardId(911),
            PlayerId(1),
            "Stale Revealed Card".to_string(),
            Zone::Library,
        );
        state.objects.get_mut(&stale).unwrap().card_types.core_types = vec![CoreType::Creature];
        state
            .tracked_object_sets
            .insert(TrackedSetId(5), vec![stale]);
        state.next_tracked_set_id = 6;
        assert!(state.players[0].library.is_empty());

        let categories = vec![
            CoreType::Artifact,
            CoreType::Battle,
            CoreType::Creature,
            CoreType::Enchantment,
            CoreType::Instant,
            CoreType::Land,
            CoreType::Planeswalker,
            CoreType::Sorcery,
        ];
        let choose = ResolvedAbility::new(
            Effect::ChooseFromZone {
                count: categories.len() as u32,
                zone: Zone::Library,
                additional_zones: Vec::new(),
                zone_owner: ZoneOwner::Controller,
                filter: None,
                chooser: Chooser::Controller.into(),
                candidate_source: crate::types::ability::ZoneChoiceCandidateSource::Legacy,
                reciprocal_role: None,
                gather_role: None,
                up_to: true,
                constraint: Some(ChooseFromZoneConstraint::DistinctCardTypes { categories }),
                selection: crate::types::ability::CardSelectionMode::Chosen,
            },
            vec![],
            source,
            PlayerId(0),
        );
        let reveal = ResolvedAbility {
            sub_ability: Some(Box::new(choose)),
            ..ResolvedAbility::new(
                Effect::RevealTop {
                    player: TargetFilter::Controller,
                    count: 10,
                },
                vec![],
                source,
                PlayerId(0),
            )
        };

        let mut events = Vec::new();
        resolve_ability_chain(&mut state, &reveal, &mut events, 0).unwrap();

        assert!(
            !matches!(state.waiting_for, WaitingFor::ChooseFromZoneChoice { .. }),
            "an empty reveal must not create a choice from an older tracked set"
        );
        assert_eq!(
            state.last_parent_target_missing_reason,
            Some(crate::types::ability::ParentTargetMissingReason::ChooseFromZone)
        );
        assert_eq!(state.objects[&stale].zone, Zone::Library);
    }

    #[test]
    fn atraxa_style_choice_puts_all_unchosen_cards_on_bottom() {
        use super::super::resolve_ability_chain;
        use crate::game::engine::apply;
        use crate::types::ability::{LibraryPosition, QuantityExpr, TargetFilter};
        use crate::types::actions::GameAction;

        let mut state = GameState::new_two_player(42);
        let source = create_object(
            &mut state,
            CardId(900),
            PlayerId(0),
            "Atraxa, Grand Unifier".to_string(),
            Zone::Battlefield,
        );
        let mut revealed = Vec::new();
        for i in 0..10 {
            let id = create_object(
                &mut state,
                CardId(i + 1),
                PlayerId(0),
                format!("Revealed Card {i}"),
                Zone::Library,
            );
            state.objects.get_mut(&id).unwrap().card_types.core_types = vec![match i % 3 {
                0 => CoreType::Creature,
                1 => CoreType::Instant,
                _ => CoreType::Land,
            }];
            revealed.push(id);
        }
        let padding = create_object(
            &mut state,
            CardId(50),
            PlayerId(0),
            "Library Padding".to_string(),
            Zone::Library,
        );
        let mut ordered_library = revealed.clone();
        ordered_library.push(padding);
        state.players[0].library = ordered_library.into();

        let bottom = Box::new(ResolvedAbility::new(
            Effect::PutAtLibraryPosition {
                target: TargetFilter::ExiledBySource,
                count: QuantityExpr::Fixed { value: 0 },
                position: LibraryPosition::Bottom,
                arranger: None,
            },
            vec![],
            source,
            PlayerId(0),
        ));
        let change_zone = Box::new(ResolvedAbility {
            sub_ability: Some(bottom),
            ..ResolvedAbility::new(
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
                source,
                PlayerId(0),
            )
        });
        let choose = ResolvedAbility {
            sub_ability: Some(change_zone),
            ..ResolvedAbility::new(
                Effect::ChooseFromZone {
                    count: 8,
                    zone: Zone::Library,
                    additional_zones: Vec::new(),
                    zone_owner: ZoneOwner::Controller,
                    filter: None,
                    chooser: Chooser::Controller.into(),
                    candidate_source: crate::types::ability::ZoneChoiceCandidateSource::Legacy,
                    reciprocal_role: None,
                    gather_role: None,
                    up_to: true,
                    constraint: Some(ChooseFromZoneConstraint::DistinctCardTypes {
                        categories: vec![CoreType::Creature, CoreType::Instant, CoreType::Land],
                    }),
                    selection: crate::types::ability::CardSelectionMode::Chosen,
                },
                vec![],
                source,
                PlayerId(0),
            )
        };
        let reveal = ResolvedAbility {
            sub_ability: Some(Box::new(choose)),
            ..ResolvedAbility::new(
                Effect::RevealTop {
                    player: TargetFilter::Controller,
                    count: 10,
                },
                vec![],
                source,
                PlayerId(0),
            )
        };

        let mut events = Vec::new();
        resolve_ability_chain(&mut state, &reveal, &mut events, 0).unwrap();
        let chosen = vec![revealed[0], revealed[1], revealed[2]];
        apply(
            &mut state,
            PlayerId(0),
            GameAction::SelectCards {
                cards: chosen.clone(),
            },
        )
        .unwrap();

        assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
        for id in &chosen {
            assert_eq!(state.objects[id].zone, Zone::Hand);
        }
        let mut bottom_cards: Vec<_> = state.players[0].library.iter().skip(1).copied().collect();
        let mut unchosen: Vec<_> = revealed
            .iter()
            .filter(|id| !chosen.contains(id))
            .copied()
            .collect();
        bottom_cards.sort_by_key(|id| id.0);
        unchosen.sort_by_key(|id| id.0);
        assert_eq!(state.players[0].library[0], padding);
        assert_eq!(bottom_cards, unchosen);
    }

    /// CR 608.2d (override): a random `ChooseFromZone` picks the card(s) itself
    /// (no interactive prompt) and writes them onto the ability's `targets` so
    /// the chain forwards them to the sub-ability. Deterministic under seed.
    #[test]
    fn resolve_random_in_chain_picks_without_prompting() {
        let mut state = GameState::new_two_player(42);
        let card1 = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Card A".to_string(),
            Zone::Exile,
        );
        let card2 = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Card B".to_string(),
            Zone::Exile,
        );
        state
            .tracked_object_sets
            .insert(TrackedSetId(1), vec![card1, card2]);
        state.next_tracked_set_id = 2;

        let mut ability = ResolvedAbility::new(
            Effect::ChooseFromZone {
                count: 1,
                zone: Zone::Exile,
                additional_zones: Vec::new(),
                zone_owner: ZoneOwner::Controller,
                filter: None,
                chooser: Chooser::Controller.into(),
                candidate_source: crate::types::ability::ZoneChoiceCandidateSource::Legacy,
                reciprocal_role: None,
                gather_role: None,
                up_to: false,
                constraint: None,
                selection: crate::types::ability::CardSelectionMode::Random,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();

        let handled = resolve_random_in_chain(&mut state, &mut ability, &mut events);
        assert!(handled, "random ChooseFromZone must be handled inline");
        assert!(
            !matches!(state.waiting_for, WaitingFor::ChooseFromZoneChoice { .. }),
            "random selection must not raise an interactive prompt"
        );
        assert_eq!(ability.targets.len(), 1, "exactly one card picked");
        match &ability.targets[0] {
            TargetRef::Object(id) => assert!(*id == card1 || *id == card2),
            other => panic!("expected an object target, got {other:?}"),
        }
    }

    #[test]
    fn resolve_random_in_chain_ignores_non_random() {
        // Building-block regression: a Chosen ChooseFromZone is left to the
        // interactive `resolve` path (returns false, raises nothing here).
        let mut state = GameState::new_two_player(42);
        let mut ability = ResolvedAbility::new(
            Effect::ChooseFromZone {
                count: 1,
                zone: Zone::Exile,
                additional_zones: Vec::new(),
                zone_owner: ZoneOwner::Controller,
                filter: None,
                chooser: Chooser::Controller.into(),
                candidate_source: crate::types::ability::ZoneChoiceCandidateSource::Legacy,
                reciprocal_role: None,
                gather_role: None,
                up_to: false,
                constraint: None,
                selection: crate::types::ability::CardSelectionMode::Chosen,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();
        assert!(!resolve_random_in_chain(
            &mut state,
            &mut ability,
            &mut events
        ));
    }

    /// A `count`-card `LibraryTop` pick over `zone_owner`'s library that opens
    /// its gathering instruction's set, with the default selection the parser
    /// emits.
    fn library_top_choice(count: u32, zone_owner: ZoneOwner) -> Effect {
        Effect::ChooseFromZone {
            count,
            zone: Zone::Library,
            additional_zones: Vec::new(),
            zone_owner,
            filter: None,
            chooser: Chooser::Controller.into(),
            candidate_source: ZoneChoiceCandidateSource::LibraryTop,
            reciprocal_role: None,
            gather_role: Some(ZoneChoiceGatherRole::Opens),
            up_to: false,
            constraint: None,
            selection: CardSelectionMode::default(),
        }
    }

    /// `effect` resolving from `ObjectId(100)` for P0 with `targets`, followed
    /// by `sub` when given.
    fn ability_then(
        effect: Effect,
        targets: Vec<TargetRef>,
        sub: Option<Effect>,
    ) -> ResolvedAbility {
        let mut ability = ResolvedAbility::new(effect, targets, ObjectId(100), PlayerId(0));
        ability.sub_ability = sub.map(|sub| {
            Box::new(ResolvedAbility::new(
                sub,
                vec![],
                ObjectId(100),
                PlayerId(0),
            ))
        });
        ability
    }

    /// `ChangeZoneAll { origin: None, Exile, TrackedSet(0) }` — the
    /// subject-exile list's single mover, which reads the chain set.
    fn exile_tracked_set() -> Effect {
        Effect::ChangeZoneAll {
            actor: crate::types::ability::LibraryInstructionActor::Controller,
            origin: None,
            destination: Zone::Exile,
            target: TargetFilter::TrackedSet {
                id: TrackedSetId(0),
            },
            enters_under: None,
            enter_tapped: crate::types::zones::EtbTapState::Unspecified,
            enters_attacking: false,
            enter_with_counters: vec![],
            conditional_enter_with_counters: vec![],
            face_down_profile: None,
            library_position: None,
            library_shuffle: Default::default(),
            random_order: false,
            host_restriction: None,
        }
    }

    fn choose_from_zone_resolutions(events: &[GameEvent]) -> usize {
        events
            .iter()
            .filter(|e| {
                matches!(
                    e,
                    GameEvent::EffectResolved {
                        kind: EffectKind::ChooseFromZone,
                        ..
                    }
                )
            })
            .count()
    }

    /// The game RNG's position: outcome draws made, and the generator's word
    /// position. Unchanged means no random draw at all.
    fn rng_position(state: &GameState) -> (u64, u128) {
        (state.rng.outcome_draws(), state.rng.get_word_pos())
    }

    /// Library cards for `owner`, created in order; the first is on top.
    fn library_cards(state: &mut GameState, owner: PlayerId, names: &[&str]) -> Vec<ObjectId> {
        names
            .iter()
            .enumerate()
            .map(|(i, name)| {
                create_object(
                    state,
                    CardId(200 + owner.0 as u64 * 10 + i as u64),
                    owner,
                    name.to_string(),
                    Zone::Library,
                )
            })
            .collect()
    }

    /// `resolve_candidate_cards` for `ability`'s own `ChooseFromZone` fields.
    fn candidates_of(
        state: &GameState,
        ability: &ResolvedAbility,
    ) -> Result<Vec<ObjectId>, EffectError> {
        let Effect::ChooseFromZone {
            zone,
            additional_zones,
            zone_owner,
            filter,
            candidate_source,
            ..
        } = &ability.effect
        else {
            panic!("expected ChooseFromZone, got {:?}", ability.effect);
        };
        resolve_candidate_cards(
            state,
            ability,
            *zone,
            additional_zones,
            *zone_owner,
            filter.as_ref(),
            *candidate_source,
        )
    }

    /// R10b. CR 401.2: the `LibraryTop` pool is the top `count` cards of the
    /// owner's library, top first.
    #[test]
    fn library_top_pool_is_the_top_count_cards() {
        let mut state = GameState::new_two_player(42);
        let lib = library_cards(&mut state, PlayerId(1), &["A", "B", "C"]);
        assert_eq!(
            state
                .library_of(PlayerId(1))
                .iter()
                .copied()
                .collect::<Vec<_>>(),
            lib,
            "fixture: the first created card is on top"
        );

        let single = ResolvedAbility::new(
            library_top_choice(2, ZoneOwner::TargetedPlayer),
            vec![TargetRef::Player(PlayerId(1))],
            ObjectId(100),
            PlayerId(0),
        );
        assert_eq!(
            candidates_of(&state, &single).unwrap(),
            vec![lib[0], lib[1]]
        );
    }

    /// R10b. CR 401.2: `LibraryTop` refuses any pick other than an unfiltered,
    /// library-only pool taken whole — a random selection, `up_to`, a
    /// constraint or a reciprocal role would each shape a selection from it, and
    /// a chooser other than the inert default would read as one. It exists only
    /// inside a gathering instruction, so a pick with no gather role is refused,
    /// and so is a pool read from every owner at once.
    #[test]
    fn library_top_rejects_invalid_shape() {
        let mut state = GameState::new_two_player(42);
        library_cards(&mut state, PlayerId(1), &["A", "B"]);
        let ability = |effect: Effect| {
            ResolvedAbility::new(
                effect,
                vec![TargetRef::Player(PlayerId(1))],
                ObjectId(100),
                PlayerId(0),
            )
        };
        let mutate = |edit: &dyn Fn(&mut Effect)| {
            let mut effect = library_top_choice(1, ZoneOwner::TargetedPlayer);
            edit(&mut effect);
            effect
        };
        let invalid: [&dyn Fn(&mut Effect); 10] = [
            &|e: &mut Effect| {
                if let Effect::ChooseFromZone { gather_role, .. } = e {
                    *gather_role = None;
                }
            },
            &|e: &mut Effect| {
                if let Effect::ChooseFromZone { zone_owner, .. } = e {
                    *zone_owner = ZoneOwner::AllOwners;
                }
            },
            &|e: &mut Effect| {
                if let Effect::ChooseFromZone { filter, .. } = e {
                    *filter = Some(TargetFilter::Any);
                }
            },
            &|e: &mut Effect| {
                if let Effect::ChooseFromZone {
                    additional_zones, ..
                } = e
                {
                    additional_zones.push(Zone::Graveyard);
                }
            },
            &|e: &mut Effect| {
                if let Effect::ChooseFromZone { zone, .. } = e {
                    *zone = Zone::Graveyard;
                }
            },
            &|e: &mut Effect| {
                if let Effect::ChooseFromZone { selection, .. } = e {
                    *selection = CardSelectionMode::Random;
                }
            },
            &|e: &mut Effect| {
                if let Effect::ChooseFromZone { chooser, .. } = e {
                    *chooser = ZoneChoiceChooser::OwningPlayer;
                }
            },
            &|e: &mut Effect| {
                if let Effect::ChooseFromZone { up_to, .. } = e {
                    *up_to = true;
                }
            },
            &|e: &mut Effect| {
                if let Effect::ChooseFromZone { constraint, .. } = e {
                    *constraint = Some(ChooseFromZoneConstraint::DistinctCardTypes {
                        categories: vec![CoreType::Creature],
                    });
                }
            },
            &|e: &mut Effect| {
                if let Effect::ChooseFromZone {
                    reciprocal_role, ..
                } = e
                {
                    *reciprocal_role = Some(ReciprocalZoneChoiceRole::Produce);
                }
            },
        ];

        // Reach-guard: the valid shape is accepted.
        let valid = ability(library_top_choice(1, ZoneOwner::TargetedPlayer));
        assert!(!candidates_of(&state, &valid).unwrap().is_empty());

        for edit in invalid {
            let single = ability(mutate(edit));
            assert!(
                candidates_of(&state, &single).is_err(),
                "shape must be refused: {:?}",
                single.effect
            );
        }
    }

    /// R10b (F2). CR 401.2: a count-2 `LibraryTop` pick, through the
    /// dispatcher's non-random resolver, takes the top two cards whole: the
    /// chain set holds them top first, no prompt is raised and the game RNG is
    /// not drawn.
    #[test]
    fn library_top_takes_the_top_cards_in_order_without_a_draw_or_prompt() {
        let mut state = GameState::new_two_player(42);
        let lib = library_cards(&mut state, PlayerId(1), &["Top", "Second", "Third"]);
        let ability = ability_then(
            library_top_choice(2, ZoneOwner::TargetedPlayer),
            vec![TargetRef::Player(PlayerId(1))],
            Some(exile_tracked_set()),
        );
        let rng_before = rng_position(&state);
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).expect("LibraryTop resolves");

        assert!(
            !matches!(state.waiting_for, WaitingFor::ChooseFromZoneChoice { .. }),
            "no player is shown the library cards (CR 401.2): {:?}",
            state.waiting_for
        );
        assert_eq!(rng_position(&state), rng_before, "no random draw");
        let set = state
            .chain_tracked_set_id
            .expect("the consumed pick is published");
        assert_eq!(state.tracked_object_sets[&set], vec![lib[0], lib[1]]);
        assert_eq!(choose_from_zone_resolutions(&events), 1);
    }

    /// R10b (F2): the same pick through the chain driver exiles exactly the top
    /// two cards with no draw and no prompt; the third card stays on top.
    #[test]
    fn library_top_chain_exiles_the_top_cards_without_a_draw() {
        let mut state = GameState::new_two_player(42);
        let lib = library_cards(&mut state, PlayerId(1), &["Top", "Second", "Third"]);
        let ability = ability_then(
            library_top_choice(2, ZoneOwner::TargetedPlayer),
            vec![TargetRef::Player(PlayerId(1))],
            Some(exile_tracked_set()),
        );
        let rng_before = rng_position(&state);
        let mut events = Vec::new();

        super::super::resolve_ability_chain(&mut state, &ability, &mut events, 0).unwrap();

        assert_eq!(state.objects[&lib[0]].zone, Zone::Exile);
        assert_eq!(state.objects[&lib[1]].zone, Zone::Exile);
        assert_eq!(
            state
                .library_of(PlayerId(1))
                .iter()
                .copied()
                .collect::<Vec<_>>(),
            vec![lib[2]]
        );
        assert_eq!(rng_position(&state), rng_before, "no random draw");
        assert!(
            !matches!(state.waiting_for, WaitingFor::ChooseFromZoneChoice { .. }),
            "{:?}",
            state.waiting_for
        );
    }

    /// R10b (X-F6). CR 401.2: a `LibraryTop` pool is one owner's library order,
    /// so a per-player `LibraryTop` pick fails closed on every path that reads
    /// it — the dispatcher, the per-player spec and the single-owner pool — with
    /// no prompt, no draw and no set published.
    #[test]
    fn each_library_top_is_refused_without_a_prompt_or_draw() {
        let mut state = GameState::new_two_player(42);
        let p1 = library_cards(&mut state, PlayerId(1), &["P1 Top", "P1 Below"]);
        library_cards(&mut state, PlayerId(0), &["P0 Top", "P0 Below"]);

        // Reach-guard: the single-owner shape resolves and takes the top card.
        let single = ability_then(
            library_top_choice(1, ZoneOwner::TargetedPlayer),
            vec![TargetRef::Player(PlayerId(1))],
            Some(exile_tracked_set()),
        );
        let mut events = Vec::new();
        resolve(&mut state, &single, &mut events).expect("single-owner LibraryTop resolves");
        let set = state.chain_tracked_set_id.expect("the pick is published");
        assert_eq!(state.tracked_object_sets[&set], vec![p1[0]]);

        let each = ability_then(
            library_top_choice(1, ZoneOwner::Each(PerPlayerScope::AllPlayers)),
            vec![],
            Some(exile_tracked_set()),
        );
        let rng_before = rng_position(&state);
        let chain_before = state.chain_tracked_set_id;
        let mut events = Vec::new();
        assert!(resolve(&mut state, &each, &mut events).is_err());
        assert!(PerPlayerSpec::of(&each).is_err());
        assert!(candidates_of(&state, &each).is_err());
        assert!(
            !matches!(state.waiting_for, WaitingFor::ChooseFromZoneChoice { .. }),
            "{:?}",
            state.waiting_for
        );
        assert_eq!(rng_position(&state), rng_before, "no random draw");
        assert_eq!(state.chain_tracked_set_id, chain_before, "no set published");
        assert_eq!(choose_from_zone_resolutions(&events), 0);
    }

    /// R10b (X-F4 + X-F2). CR 608.2c: the library leg opens its gathering
    /// instruction's set: a fresh set holding only its pick, never the set an
    /// earlier instruction of the resolution published — and a bound, empty
    /// one when the library is empty.
    #[test]
    fn library_top_opens_a_fresh_set_even_when_empty() {
        // An earlier instruction's set `[earlier]` is the chain set.
        let with_earlier_set = || {
            let mut state = GameState::new_two_player(42);
            let earlier = create_object(
                &mut state,
                CardId(300),
                PlayerId(1),
                "Earlier Instruction".to_string(),
                Zone::Exile,
            );
            state
                .tracked_object_sets
                .insert(TrackedSetId(1), vec![earlier]);
            state.chain_tracked_set_id = Some(TrackedSetId(1));
            state.next_tracked_set_id = 2;
            (state, earlier)
        };
        let ability = ability_then(
            library_top_choice(1, ZoneOwner::TargetedPlayer),
            vec![TargetRef::Player(PlayerId(1))],
            Some(exile_tracked_set()),
        );

        let (mut state, earlier) = with_earlier_set();
        let lib = library_cards(&mut state, PlayerId(1), &["Top", "Below"]);
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).expect("LibraryTop resolves");
        let opened = state.chain_tracked_set_id.expect("the pick is published");
        assert_ne!(opened, TrackedSetId(1), "a fresh set, not the earlier one");
        assert_eq!(state.tracked_object_sets[&opened], vec![lib[0]]);
        assert_eq!(state.tracked_object_sets[&TrackedSetId(1)], vec![earlier]);

        // An empty library still opens a fresh, empty set.
        let (mut empty, _) = with_earlier_set();
        assert!(empty.library_of(PlayerId(1)).is_empty());
        let mut events = Vec::new();
        resolve(&mut empty, &ability, &mut events).expect("LibraryTop resolves");
        assert_eq!(choose_from_zone_resolutions(&events), 1);
        let opened = empty
            .chain_tracked_set_id
            .expect("an empty set is published");
        assert_ne!(opened, TrackedSetId(1));
        assert_eq!(empty.tracked_object_sets.get(&opened), Some(&Vec::new()));
    }

    /// R10b (F2). A random `LibraryTop` pick is a refused shape, so the random
    /// chain step fails closed on both paths before drawing: no panic, nothing
    /// picked, the RNG untouched.
    #[test]
    fn random_library_top_is_refused_without_a_draw() {
        let mut state = GameState::new_two_player(42);
        library_cards(&mut state, PlayerId(0), &["P0 Top", "P0 Below"]);
        library_cards(&mut state, PlayerId(1), &["P1 Top", "P1 Below"]);
        // No gather role: the refusal under test is the `LibraryTop` shape's.
        let random = |candidate_source: ZoneChoiceCandidateSource, zone_owner: ZoneOwner| {
            let mut effect = library_top_choice(1, zone_owner);
            if let Effect::ChooseFromZone {
                selection,
                candidate_source: source,
                gather_role,
                ..
            } = &mut effect
            {
                *selection = CardSelectionMode::Random;
                *source = candidate_source;
                *gather_role = None;
            }
            effect
        };
        let each = ZoneOwner::Each(PerPlayerScope::AllPlayers);

        // Reach-guard: a random `Direct` per-player library pick runs the same
        // branch, draws, and picks one card from each library.
        let mut direct = ability_then(
            random(ZoneChoiceCandidateSource::Direct, each),
            vec![],
            None,
        );
        let draws_before = state.rng.outcome_draws();
        let mut events = Vec::new();
        assert!(resolve_random_in_chain(
            &mut state,
            &mut direct,
            &mut events
        ));
        assert_eq!(direct.targets.len(), 2);
        assert!(state.rng.outcome_draws() > draws_before);

        let rng_before = rng_position(&state);
        let mut per_player = ability_then(
            random(ZoneChoiceCandidateSource::LibraryTop, each),
            vec![],
            None,
        );
        let mut events = Vec::new();
        assert!(resolve_random_in_chain(
            &mut state,
            &mut per_player,
            &mut events
        ));
        assert!(per_player.targets.is_empty());
        let fresh = state
            .chain_tracked_set_id
            .expect("a fresh set is published");
        assert_eq!(state.tracked_object_sets.get(&fresh), Some(&Vec::new()));
        assert_eq!(choose_from_zone_resolutions(&events), 1);

        let mut single = ability_then(
            random(
                ZoneChoiceCandidateSource::LibraryTop,
                ZoneOwner::TargetedPlayer,
            ),
            vec![TargetRef::Player(PlayerId(1))],
            None,
        );
        let mut events = Vec::new();
        assert!(resolve_random_in_chain(
            &mut state,
            &mut single,
            &mut events
        ));
        assert!(!single
            .targets
            .iter()
            .any(|t| matches!(t, TargetRef::Object(_))));
        assert_eq!(choose_from_zone_resolutions(&events), 1);
        assert_eq!(rng_position(&state), rng_before, "no random draw");
    }

    /// A random single-pool graveyard pick from the controller's graveyard,
    /// followed by `sub`.
    fn random_graveyard_pick_then(sub: Effect) -> ResolvedAbility {
        let mut ability = ResolvedAbility::new(
            Effect::ChooseFromZone {
                count: 1,
                zone: Zone::Graveyard,
                additional_zones: Vec::new(),
                zone_owner: ZoneOwner::Controller,
                filter: None,
                chooser: Chooser::Controller.into(),
                candidate_source: ZoneChoiceCandidateSource::Direct,
                reciprocal_role: None,
                gather_role: None,
                up_to: false,
                constraint: None,
                selection: CardSelectionMode::Random,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        ability.sub_ability = Some(Box::new(ResolvedAbility::new(
            sub,
            vec![],
            ObjectId(100),
            PlayerId(0),
        )));
        ability
    }

    /// Chain set `[x]` already published by an earlier leg, plus one graveyard
    /// card for the pick.
    fn chain_set_with_graveyard_card(state: &mut GameState) -> (ObjectId, ObjectId) {
        let x = create_object(
            state,
            CardId(300),
            PlayerId(1),
            "Earlier Leg".to_string(),
            Zone::Library,
        );
        let g = create_object(
            state,
            CardId(301),
            PlayerId(0),
            "Graveyard Card".to_string(),
            Zone::Graveyard,
        );
        state.tracked_object_sets.insert(TrackedSetId(1), vec![x]);
        state.chain_tracked_set_id = Some(TrackedSetId(1));
        state.next_tracked_set_id = 2;
        (x, g)
    }

    /// `ability` with its `ChooseFromZone` gather role set to `role`.
    fn with_gather(mut ability: ResolvedAbility, role: ZoneChoiceGatherRole) -> ResolvedAbility {
        if let Effect::ChooseFromZone { gather_role, .. } = &mut ability.effect {
            *gather_role = Some(role);
        }
        ability
    }

    /// The tracked-set bookkeeping a publish could change.
    fn tracked_sets_snapshot(
        state: &GameState,
    ) -> (
        Option<TrackedSetId>,
        u64,
        std::collections::HashMap<TrackedSetId, Vec<ObjectId>>,
    ) {
        (
            state.chain_tracked_set_id,
            state.next_tracked_set_id,
            state
                .tracked_object_sets
                .iter()
                .map(|(id, members)| (*id, members.clone()))
                .collect(),
        )
    }

    /// MED-2 (b). A random `Direct` pick with no gather role publishes nothing,
    /// as at base, even when the following text reads the chain's tracked set
    /// and an earlier set is open (Signal the Clans' "choose a creature card at
    /// random from among them" after a search): the pick is handed on as its
    /// targets only, and the earlier set is left byte-identical.
    #[test]
    fn random_direct_pick_without_gather_role_leaves_chain_set_unchanged() {
        let mut state = GameState::new_two_player(42);
        let (_, g) = chain_set_with_graveyard_card(&mut state);
        let mut ability = random_graveyard_pick_then(exile_tracked_set());
        let before = tracked_sets_snapshot(&state);
        let mut events = Vec::new();
        assert!(resolve_random_in_chain(
            &mut state,
            &mut ability,
            &mut events
        ));
        // Reach-guard: the pick was made.
        assert_eq!(ability.targets, vec![TargetRef::Object(g)]);
        assert_eq!(tracked_sets_snapshot(&state), before);
    }

    /// R11 (U4): with no tracked-set consumer after it, the pick is handed on
    /// as targets only and the chain set is unchanged.
    #[test]
    fn random_direct_pick_does_not_publish_without_consumer() {
        let mut state = GameState::new_two_player(42);
        let (x, g) = chain_set_with_graveyard_card(&mut state);
        let mut ability = random_graveyard_pick_then(Effect::ChangeZone {
            actor: crate::types::ability::LibraryInstructionActor::Controller,
            library_shuffle: Default::default(),
            origin: Some(Zone::Graveyard),
            destination: Zone::Exile,
            target: TargetFilter::ParentTarget,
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
        });
        let mut events = Vec::new();
        assert!(resolve_random_in_chain(
            &mut state,
            &mut ability,
            &mut events
        ));
        assert_eq!(ability.targets, vec![TargetRef::Object(g)]);
        assert_eq!(state.tracked_object_sets[&TrackedSetId(1)], vec![x]);
    }

    /// MED-2 (c). CR 608.2c + CR 608.2f: a random `Direct` pick that `Joins`
    /// its instruction adds its pick to the set the opener opened.
    #[test]
    fn random_direct_joins_pick_extends_the_open_set() {
        let mut state = GameState::new_two_player(42);
        let (x, g) = chain_set_with_graveyard_card(&mut state);
        let mut ability = with_gather(
            random_graveyard_pick_then(exile_tracked_set()),
            ZoneChoiceGatherRole::Joins,
        );
        let mut events = Vec::new();
        assert!(resolve_random_in_chain(
            &mut state,
            &mut ability,
            &mut events
        ));
        assert_eq!(ability.targets, vec![TargetRef::Object(g)]);
        assert_eq!(state.chain_tracked_set_id, Some(TrackedSetId(1)));
        assert_eq!(state.tracked_object_sets[&TrackedSetId(1)], vec![x, g]);
    }

    /// MED-2 (c). CR 608.2c + CR 608.2f: a random `Direct` pick that `Opens`
    /// its instruction publishes a fresh set holding only its pick; the set an
    /// earlier instruction published is neither extended nor read.
    #[test]
    fn random_direct_opens_pick_publishes_a_fresh_set() {
        let mut state = GameState::new_two_player(42);
        let (x, g) = chain_set_with_graveyard_card(&mut state);
        let mut ability = with_gather(
            random_graveyard_pick_then(exile_tracked_set()),
            ZoneChoiceGatherRole::Opens,
        );
        let mut events = Vec::new();
        assert!(resolve_random_in_chain(
            &mut state,
            &mut ability,
            &mut events
        ));
        let opened = state.chain_tracked_set_id.expect("a set is opened");
        assert_ne!(opened, TrackedSetId(1), "a fresh set, not the earlier one");
        assert_eq!(state.tracked_object_sets[&opened], vec![g]);
        assert_eq!(state.tracked_object_sets[&TrackedSetId(1)], vec![x]);
    }

    /// MED-2 (c) + MED-1. CR 609.3 + CR 608.2b: an opening random pick whose
    /// pool is empty, or whose owner can't be determined because the subject it
    /// reads is no longer a legal target, still opens a fresh, empty set. A
    /// joining pick in the same position publishes nothing.
    #[test]
    fn random_direct_gather_publishes_by_role_for_an_empty_or_ownerless_pool() {
        // P1's graveyard pick, read through the targeted subject.
        let pick = |targets: Vec<TargetRef>, role: ZoneChoiceGatherRole| {
            let mut ability = with_gather(random_graveyard_pick_then(exile_tracked_set()), role);
            if let Effect::ChooseFromZone { zone_owner, .. } = &mut ability.effect {
                *zone_owner = ZoneOwner::TargetedPlayer;
            }
            ability.targets = targets;
            ability.declared_player_target_slots.clear();
            ability
        };
        let earlier_set = || {
            let mut state = GameState::new_two_player(42);
            let x = create_object(
                &mut state,
                CardId(300),
                PlayerId(1),
                "Earlier Instruction".to_string(),
                Zone::Exile,
            );
            state.tracked_object_sets.insert(TrackedSetId(1), vec![x]);
            state.chain_tracked_set_id = Some(TrackedSetId(1));
            state.next_tracked_set_id = 2;
            state
        };
        let subject = vec![TargetRef::Player(PlayerId(1))];

        // Reach-guard: with a card in the subject's graveyard the opener picks it.
        let mut state = earlier_set();
        let card = create_object(
            &mut state,
            CardId(301),
            PlayerId(1),
            "Subject Graveyard".to_string(),
            Zone::Graveyard,
        );
        let mut ability = pick(subject.clone(), ZoneChoiceGatherRole::Opens);
        assert!(resolve_random_in_chain(
            &mut state,
            &mut ability,
            &mut Vec::new()
        ));
        let opened = state.chain_tracked_set_id.expect("a set is opened");
        assert_eq!(state.tracked_object_sets[&opened], vec![card]);

        for targets in [subject, Vec::new()] {
            let mut state = earlier_set();
            let mut opener = pick(targets.clone(), ZoneChoiceGatherRole::Opens);
            let mut events = Vec::new();
            assert!(resolve_random_in_chain(
                &mut state,
                &mut opener,
                &mut events
            ));
            assert_eq!(choose_from_zone_resolutions(&events), 1);
            let opened = state.chain_tracked_set_id.expect("an empty set is opened");
            assert_ne!(opened, TrackedSetId(1), "{targets:?}");
            assert_eq!(state.tracked_object_sets.get(&opened), Some(&Vec::new()));

            let mut state = earlier_set();
            let before = tracked_sets_snapshot(&state);
            let mut joiner = pick(targets.clone(), ZoneChoiceGatherRole::Joins);
            assert!(resolve_random_in_chain(
                &mut state,
                &mut joiner,
                &mut Vec::new()
            ));
            assert_eq!(tracked_sets_snapshot(&state), before, "{targets:?}");
        }
    }

    /// MED-2 (c) + MED-1. CR 608.2c + CR 608.2b: a `LibraryTop` pick that joins
    /// its instruction adds the top card to the open set; with no determinable
    /// owner (the subject is an illegal target), an opening pick still opens a
    /// fresh, empty set and a joining one publishes nothing — neither is an
    /// error that skips the publish.
    #[test]
    fn library_top_publishes_by_role_with_and_without_an_owner() {
        let earlier_set = || {
            let mut state = GameState::new_two_player(42);
            let x = create_object(
                &mut state,
                CardId(300),
                PlayerId(1),
                "Earlier Instruction".to_string(),
                Zone::Exile,
            );
            state.tracked_object_sets.insert(TrackedSetId(1), vec![x]);
            state.chain_tracked_set_id = Some(TrackedSetId(1));
            state.next_tracked_set_id = 2;
            (state, x)
        };
        let pick = |targets: Vec<TargetRef>, role: ZoneChoiceGatherRole| {
            with_gather(
                ability_then(
                    library_top_choice(1, ZoneOwner::TargetedPlayer),
                    targets,
                    Some(exile_tracked_set()),
                ),
                role,
            )
        };

        let (mut state, x) = earlier_set();
        let lib = library_cards(&mut state, PlayerId(1), &["Top", "Below"]);
        resolve(
            &mut state,
            &pick(
                vec![TargetRef::Player(PlayerId(1))],
                ZoneChoiceGatherRole::Joins,
            ),
            &mut Vec::new(),
        )
        .expect("a joining LibraryTop pick resolves");
        assert_eq!(state.chain_tracked_set_id, Some(TrackedSetId(1)));
        assert_eq!(state.tracked_object_sets[&TrackedSetId(1)], vec![x, lib[0]]);

        // No player target: the subject can't be determined.
        let (mut state, _) = earlier_set();
        library_cards(&mut state, PlayerId(1), &["Top", "Below"]);
        let mut events = Vec::new();
        resolve(
            &mut state,
            &pick(Vec::new(), ZoneChoiceGatherRole::Opens),
            &mut events,
        )
        .expect("an ownerless opening pick resolves as an empty pool");
        assert_eq!(choose_from_zone_resolutions(&events), 1);
        let opened = state.chain_tracked_set_id.expect("an empty set is opened");
        assert_ne!(opened, TrackedSetId(1));
        assert_eq!(state.tracked_object_sets.get(&opened), Some(&Vec::new()));

        let (mut state, _) = earlier_set();
        library_cards(&mut state, PlayerId(1), &["Top", "Below"]);
        let before = tracked_sets_snapshot(&state);
        resolve(
            &mut state,
            &pick(Vec::new(), ZoneChoiceGatherRole::Joins),
            &mut Vec::new(),
        )
        .expect("an ownerless joining pick resolves as an empty pool");
        assert_eq!(tracked_sets_snapshot(&state), before);
    }

    /// A gather role is honored only by a `LibraryTop` pick and a random
    /// single-owner `Direct` pick. On every other path it fails closed: the
    /// prompting resolver returns an error with no prompt, and a random pick of
    /// any other shape makes no draw and picks nothing. Its empty pick is
    /// published by role, as an empty pool is: an opening pick opens a fresh,
    /// empty set, so the instruction's action cannot read the earlier
    /// instruction's set, and a joining pick publishes nothing.
    #[test]
    fn gather_role_off_its_two_paths_is_refused_without_a_prompt_or_draw() {
        let state_with_graveyard_cards = || {
            let mut state = GameState::new_two_player(42);
            for (i, owner) in [PlayerId(0), PlayerId(1)].into_iter().enumerate() {
                create_object(
                    &mut state,
                    CardId(310 + i as u64),
                    owner,
                    "Graveyard Card".to_string(),
                    Zone::Graveyard,
                );
            }
            let x = create_object(
                &mut state,
                CardId(300),
                PlayerId(1),
                "Earlier Instruction".to_string(),
                Zone::Exile,
            );
            state.tracked_object_sets.insert(TrackedSetId(1), vec![x]);
            state.chain_tracked_set_id = Some(TrackedSetId(1));
            state.next_tracked_set_id = 2;
            state
        };
        let random_pick = || random_graveyard_pick_then(exile_tracked_set());

        // The prompting path. Reach-guard: without a role it prompts.
        let chosen = || {
            let mut ability = random_pick();
            if let Effect::ChooseFromZone { selection, .. } = &mut ability.effect {
                *selection = CardSelectionMode::Chosen;
            }
            ability
        };
        let mut state = state_with_graveyard_cards();
        resolve(&mut state, &chosen(), &mut Vec::new()).expect("an ordinary choice prompts");
        assert!(matches!(
            state.waiting_for,
            WaitingFor::ChooseFromZoneChoice { .. }
        ));
        let mut state = state_with_graveyard_cards();
        let before = (tracked_sets_snapshot(&state), rng_position(&state));
        let mut events = Vec::new();
        assert!(resolve(
            &mut state,
            &with_gather(chosen(), ZoneChoiceGatherRole::Opens),
            &mut events
        )
        .is_err());
        assert!(!matches!(
            state.waiting_for,
            WaitingFor::ChooseFromZoneChoice { .. }
        ));
        assert_eq!(
            (tracked_sets_snapshot(&state), rng_position(&state)),
            before
        );
        assert_eq!(choose_from_zone_resolutions(&events), 0);

        // The random paths. Reach-guard: the supported shape draws and joins.
        let mut state = state_with_graveyard_cards();
        let draws_before = state.rng.outcome_draws();
        let mut joining = with_gather(random_pick(), ZoneChoiceGatherRole::Joins);
        assert!(resolve_random_in_chain(
            &mut state,
            &mut joining,
            &mut Vec::new()
        ));
        assert!(state.rng.outcome_draws() > draws_before);
        assert_eq!(state.tracked_object_sets[&TrackedSetId(1)].len(), 2);

        let refused: [&dyn Fn(&mut Effect); 4] = [
            &|e: &mut Effect| {
                if let Effect::ChooseFromZone { zone_owner, .. } = e {
                    *zone_owner = ZoneOwner::Each(PerPlayerScope::AllPlayers);
                }
            },
            &|e: &mut Effect| {
                if let Effect::ChooseFromZone { zone_owner, .. } = e {
                    *zone_owner = ZoneOwner::AllOwners;
                }
            },
            &|e: &mut Effect| {
                if let Effect::ChooseFromZone {
                    candidate_source, ..
                } = e
                {
                    *candidate_source = ZoneChoiceCandidateSource::Tracked;
                }
            },
            &|e: &mut Effect| {
                if let Effect::ChooseFromZone {
                    reciprocal_role, ..
                } = e
                {
                    *reciprocal_role = Some(ReciprocalZoneChoiceRole::Produce);
                }
            },
        ];
        for edit in refused {
            for role in [ZoneChoiceGatherRole::Opens, ZoneChoiceGatherRole::Joins] {
                let mut state = state_with_graveyard_cards();
                let mut ability = with_gather(random_pick(), role);
                edit(&mut ability.effect);
                let (sets_before, rng_before) =
                    (tracked_sets_snapshot(&state), rng_position(&state));
                let mut events = Vec::new();
                assert!(resolve_random_in_chain(
                    &mut state,
                    &mut ability,
                    &mut events
                ));
                assert!(
                    ability.targets.is_empty(),
                    "nothing picked: {:?}",
                    ability.effect
                );
                assert_eq!(
                    rng_position(&state),
                    rng_before,
                    "no draw: {:?}",
                    ability.effect
                );
                match role {
                    ZoneChoiceGatherRole::Opens => {
                        let opened = state
                            .chain_tracked_set_id
                            .expect("an opening pick opens a set");
                        assert_ne!(
                            opened,
                            TrackedSetId(1),
                            "a fresh set, not the earlier one: {:?}",
                            ability.effect
                        );
                        assert_eq!(
                            state.tracked_object_sets.get(&opened),
                            Some(&Vec::new()),
                            "the opened set is empty: {:?}",
                            ability.effect
                        );
                        assert_eq!(
                            state.tracked_object_sets.get(&TrackedSetId(1)),
                            sets_before.2.get(&TrackedSetId(1)),
                            "the earlier set is untouched: {:?}",
                            ability.effect
                        );
                    }
                    ZoneChoiceGatherRole::Joins => assert_eq!(
                        tracked_sets_snapshot(&state),
                        sets_before,
                        "a joining pick publishes nothing: {:?}",
                        ability.effect
                    ),
                }
                assert_eq!(choose_from_zone_resolutions(&events), 1);
            }
        }
    }

    /// A random per-opponent graveyard pick of one card from `source`, run
    /// by `resolve_random_in_chain`; returns the picked cards.
    fn random_pick_from_each_opponent(
        state: &mut GameState,
        candidate_source: crate::types::ability::ZoneChoiceCandidateSource,
        targets: Vec<TargetRef>,
    ) -> Vec<ObjectId> {
        let mut ability = ResolvedAbility::new(
            Effect::ChooseFromZone {
                count: 1,
                zone: Zone::Graveyard,
                additional_zones: Vec::new(),
                zone_owner: ZoneOwner::Each(PerPlayerScope::Opponents),
                filter: None,
                chooser: Chooser::Controller.into(),
                candidate_source,
                reciprocal_role: None,
                gather_role: None,
                up_to: false,
                constraint: None,
                selection: crate::types::ability::CardSelectionMode::Random,
            },
            targets,
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();
        assert!(resolve_random_in_chain(state, &mut ability, &mut events));
        ability
            .targets
            .iter()
            .map(|target| match target {
                TargetRef::Object(id) => *id,
                other => panic!("expected an object target, got {other:?}"),
            })
            .collect()
    }

    /// Two cards in P1's graveyard: the one a source names, and an unrelated one.
    fn named_and_unrelated_graveyard_cards(state: &mut GameState) -> (ObjectId, ObjectId) {
        let named = create_object(
            state,
            CardId(1),
            PlayerId(1),
            "Named".to_string(),
            Zone::Graveyard,
        );
        let unrelated = create_object(
            state,
            CardId(2),
            PlayerId(1),
            "Unrelated".to_string(),
            Zone::Graveyard,
        );
        (named, unrelated)
    }

    /// CR 608.2c + CR 608.2d: a `Tracked` per-player random pick reads only
    /// the chain's tracked set, restricted to each player's graveyard: never
    /// an unrelated card in it, and nothing from an empty set.
    #[test]
    fn random_per_player_pick_reads_only_the_tracked_set() {
        for tracked in [true, false] {
            let mut state = GameState::new_two_player(42);
            let (named, _unrelated) = named_and_unrelated_graveyard_cards(&mut state);
            let set = if tracked { vec![named] } else { Vec::new() };
            state
                .tracked_object_sets
                .insert(TrackedSetId(1), set.clone());
            state.next_tracked_set_id = 2;
            state.chain_tracked_set_id = Some(TrackedSetId(1));
            let picked = random_pick_from_each_opponent(
                &mut state,
                crate::types::ability::ZoneChoiceCandidateSource::Tracked,
                Vec::new(),
            );
            assert_eq!(picked, set);
        }
    }

    /// CR 608.2c + CR 608.2d: a `ParentTargets` per-player random pick reads
    /// only the batch handed over as targets.
    #[test]
    fn random_per_player_pick_reads_only_the_parent_targets() {
        for handed_over in [true, false] {
            let mut state = GameState::new_two_player(42);
            let (named, _unrelated) = named_and_unrelated_graveyard_cards(&mut state);
            let batch = if handed_over { vec![named] } else { Vec::new() };
            let picked = random_pick_from_each_opponent(
                &mut state,
                crate::types::ability::ZoneChoiceCandidateSource::ParentTargets,
                batch.iter().map(|&id| TargetRef::Object(id)).collect(),
            );
            assert_eq!(picked, batch);
        }
    }

    /// CR 608.2c + CR 608.2d: a chosen per-player pick with a `Tracked` pool
    /// offers only the tracked cards in that player's zone; the same pick from
    /// `Direct` offers the whole zone.
    #[test]
    fn chosen_per_player_pick_reads_the_pinned_tracked_pool() {
        for source in [
            crate::types::ability::ZoneChoiceCandidateSource::Tracked,
            crate::types::ability::ZoneChoiceCandidateSource::Direct,
        ] {
            let mut state = GameState::new_two_player(42);
            let (named, unrelated) = named_and_unrelated_graveyard_cards(&mut state);
            state
                .tracked_object_sets
                .insert(TrackedSetId(1), vec![named]);
            state.next_tracked_set_id = 2;
            state.chain_tracked_set_id = Some(TrackedSetId(1));
            let ability = ResolvedAbility::new(
                Effect::ChooseFromZone {
                    count: 1,
                    zone: Zone::Graveyard,
                    additional_zones: Vec::new(),
                    zone_owner: ZoneOwner::Each(PerPlayerScope::Opponents),
                    filter: None,
                    chooser: Chooser::Controller.into(),
                    candidate_source: source,
                    reciprocal_role: None,
                    gather_role: None,
                    up_to: false,
                    constraint: None,
                    selection: crate::types::ability::CardSelectionMode::Chosen,
                },
                vec![],
                ObjectId(100),
                PlayerId(0),
            );
            install_test_carrier(&mut state, ObjectId(100), PlayerId(0));
            let mut events = Vec::new();
            resolve(&mut state, &ability, &mut events).expect("per-player pick opens");
            let WaitingFor::ChooseFromZoneChoice { cards, player, .. } = &state.waiting_for else {
                panic!(
                    "{source:?}: expected a pool prompt, got {:?}",
                    state.waiting_for
                );
            };
            assert_eq!(*player, PlayerId(0));
            let expected = match source {
                crate::types::ability::ZoneChoiceCandidateSource::Tracked => vec![named],
                _ => vec![named, unrelated],
            };
            assert_eq!(cards, &expected, "{source:?}");
            let frame = state
                .active_per_player_zone_choice()
                .expect("the iteration is parked");
            let pinned = (source == crate::types::ability::ZoneChoiceCandidateSource::Tracked)
                .then_some(TrackedSetId(1));
            assert_eq!(frame.tracked_pool, pinned, "{source:?}");
        }
    }

    /// Controls: a `Direct` per-player random pick reads the whole graveyard,
    /// so it picks one of the two cards; an empty graveyard gives nothing.
    #[test]
    fn random_per_player_direct_pick_reads_the_whole_graveyard() {
        let mut state = GameState::new_two_player(42);
        let (named, unrelated) = named_and_unrelated_graveyard_cards(&mut state);
        let picked = random_pick_from_each_opponent(
            &mut state,
            crate::types::ability::ZoneChoiceCandidateSource::Direct,
            Vec::new(),
        );
        assert_eq!(picked.len(), 1);
        assert!(picked[0] == named || picked[0] == unrelated);

        let mut empty = GameState::new_two_player(42);
        let picked = random_pick_from_each_opponent(
            &mut empty,
            crate::types::ability::ZoneChoiceCandidateSource::Direct,
            Vec::new(),
        );
        assert!(picked.is_empty());
    }

    /// Build a library card of a single color for the for-each-category tests.
    fn make_colored_card(
        state: &mut GameState,
        card_id: u64,
        name: &str,
        color: crate::types::mana::ManaColor,
    ) -> ObjectId {
        let id = create_object(
            state,
            CardId(card_id),
            PlayerId(0),
            name.to_string(),
            Zone::Library,
        );
        state.objects.get_mut(&id).unwrap().color = vec![color];
        id
    }

    /// CR 105.1 + CR 608.2c: the per-color member candidate pool of
    /// `ForEachCategoryExile { Color }` is restricted to cards of the bound
    /// color. With a White and a Blue card in the revealed pool, the FIRST
    /// member prompt (White, WUBRG order) must offer ONLY the White card. This
    /// flips on revert: a non-iterating or filter-blind resolver would offer
    /// both cards (or none), not the single White card.
    #[test]
    fn for_each_color_exile_first_member_offers_only_that_color() {
        use crate::types::mana::ManaColor;
        let mut state = GameState::new_two_player(7);
        let white = make_colored_card(&mut state, 1, "White Card", ManaColor::White);
        let blue = make_colored_card(&mut state, 2, "Blue Card", ManaColor::Blue);
        // The revealed pool is the chain's tracked set.
        let set_id = TrackedSetId(1);
        state.tracked_object_sets.insert(set_id, vec![white, blue]);
        state.next_tracked_set_id = 2;
        state.chain_tracked_set_id = Some(set_id);

        let ability = ResolvedAbility::new(
            Effect::ForEachCategory {
                category: crate::types::ability::IterationCategory::Color,
                chooser: Chooser::Controller,
                action: ForEachCategoryAction::ExileFromPool {
                    zone: Zone::Library,
                    up_to: true,
                },
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve_for_each_category(&mut state, &ability, &mut events).unwrap();

        match &state.waiting_for {
            WaitingFor::ChooseFromZoneChoice {
                player,
                cards,
                count,
                up_to,
                ..
            } => {
                assert_eq!(*player, PlayerId(0));
                assert_eq!(*count, 1);
                assert!(*up_to, "you-may exile is optional (0..=1)");
                assert_eq!(
                    cards,
                    &vec![white],
                    "White member must offer only the White card, got {cards:?}"
                );
            }
            other => panic!("expected ChooseFromZoneChoice for White member, got {other:?}"),
        }
        assert!(
            state.active_per_category_zone_choice().is_some(),
            "iteration must be parked after the first member"
        );
    }

    /// CR 105.1 + CR 608.2c: driving the FULL iteration through the resolution
    /// pipeline (`apply` → `handle_resolution_choice` → drain) exiles exactly one
    /// card per color member and accumulates them into the chain tracked set.
    /// With a White, a Blue, and a Black card, selecting each in turn exiles all
    /// three; declining the empty members leaves them in the library. Reverting
    /// the fix (no per-member iteration) cannot reach this state.
    #[test]
    fn for_each_color_exile_iterates_each_member_through_apply() {
        use crate::types::actions::GameAction;
        use crate::types::mana::ManaColor;
        let mut state = GameState::new_two_player(7);
        let white = make_colored_card(&mut state, 1, "White Card", ManaColor::White);
        let blue = make_colored_card(&mut state, 2, "Blue Card", ManaColor::Blue);
        let black = make_colored_card(&mut state, 3, "Black Card", ManaColor::Black);
        let set_id = TrackedSetId(1);
        state
            .tracked_object_sets
            .insert(set_id, vec![white, blue, black]);
        state.next_tracked_set_id = 2;
        state.chain_tracked_set_id = Some(set_id);

        let ability = ResolvedAbility::new(
            Effect::ForEachCategory {
                category: crate::types::ability::IterationCategory::Color,
                chooser: Chooser::Controller,
                action: ForEachCategoryAction::ExileFromPool {
                    zone: Zone::Library,
                    up_to: true,
                },
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve_for_each_category(&mut state, &ability, &mut events).unwrap();

        // WUBRG order: White, then Blue, then Black are prompted (Red/Green skip,
        // no candidate). Select the offered card at each prompt.
        for expected in [white, blue, black] {
            match &state.waiting_for {
                WaitingFor::ChooseFromZoneChoice { cards, .. } => {
                    assert_eq!(
                        cards,
                        &vec![expected],
                        "member prompt must offer only its color's card"
                    );
                }
                other => panic!("expected ChooseFromZoneChoice, got {other:?}"),
            }
            crate::game::engine::apply(
                &mut state,
                PlayerId(0),
                GameAction::SelectCards {
                    cards: vec![expected],
                },
            )
            .unwrap();
        }

        // CR 608.2c: every chosen card was exiled.
        for id in [white, blue, black] {
            assert_eq!(
                state.objects.get(&id).unwrap().zone,
                Zone::Exile,
                "card {id:?} should be exiled by its color member"
            );
        }
        // The iteration is complete (no parked member, no choice prompt).
        assert!(
            state.active_per_category_zone_choice().is_none(),
            "iteration must be disposed after every member"
        );
        // The chain tracked set holds exactly the cards exiled this way.
        let chain_id = state
            .chain_tracked_set_id
            .expect("chain tracked set rebound to the exiled cards");
        let exiled = state.tracked_object_sets.get(&chain_id).unwrap();
        assert_eq!(
            exiled.len(),
            3,
            "all three exiled cards accumulate into the chain set, got {exiled:?}"
        );
        for id in [white, blue, black] {
            assert!(exiled.contains(&id), "exiled set must contain {id:?}");
        }
    }

    /// CR 608.2c: declining a member ("you may exile") leaves that color's card
    /// in the pool — an empty `SelectCards` for the White member must NOT exile
    /// the White card, and the next member still resolves over the remaining
    /// pool. Discriminates the optional (`up_to`) per-member semantics.
    #[test]
    fn for_each_color_exile_member_decline_keeps_card() {
        use crate::types::actions::GameAction;
        use crate::types::mana::ManaColor;
        let mut state = GameState::new_two_player(7);
        let white = make_colored_card(&mut state, 1, "White Card", ManaColor::White);
        let blue = make_colored_card(&mut state, 2, "Blue Card", ManaColor::Blue);
        let set_id = TrackedSetId(1);
        state.tracked_object_sets.insert(set_id, vec![white, blue]);
        state.next_tracked_set_id = 2;
        state.chain_tracked_set_id = Some(set_id);

        let ability = ResolvedAbility::new(
            Effect::ForEachCategory {
                category: crate::types::ability::IterationCategory::Color,
                chooser: Chooser::Controller,
                action: ForEachCategoryAction::ExileFromPool {
                    zone: Zone::Library,
                    up_to: true,
                },
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve_for_each_category(&mut state, &ability, &mut events).unwrap();

        // Decline the White member (empty selection).
        crate::game::engine::apply(
            &mut state,
            PlayerId(0),
            GameAction::SelectCards { cards: vec![] },
        )
        .unwrap();
        assert_eq!(
            state.objects.get(&white).unwrap().zone,
            Zone::Library,
            "declined White card must stay in the library"
        );

        // The Blue member is prompted next; exile the Blue card.
        match &state.waiting_for {
            WaitingFor::ChooseFromZoneChoice { cards, .. } => {
                assert_eq!(cards, &vec![blue]);
            }
            other => panic!("expected Blue member prompt, got {other:?}"),
        }
        crate::game::engine::apply(
            &mut state,
            PlayerId(0),
            GameAction::SelectCards { cards: vec![blue] },
        )
        .unwrap();
        assert_eq!(state.objects.get(&blue).unwrap().zone, Zone::Exile);
        assert_eq!(state.objects.get(&white).unwrap().zone, Zone::Library);
    }

    /// CR 608.2c (Portent of Calamity tail): after the LAST category member's
    /// pick resolves, the parked continuation ("put the rest of the exiled cards
    /// into your hand" — a `ChangeZoneAll { target: TrackedSet }` over "the cards
    /// exiled this way") MUST run, and resolution MUST return to priority. This
    /// is the regression for review finding #1: if the iteration left a stale
    /// `ChooseFromZoneChoice` parked, `drain_pending_continuation` would early-
    /// return and the tail would never execute. Discriminating: the exiled cards
    /// end in HAND (continuation ran) and `waiting_for` is `Priority` (not a
    /// dangling member prompt).
    #[test]
    fn for_each_color_exile_runs_tracked_set_continuation_after_last_member() {
        use crate::types::ability::TargetFilter;
        use crate::types::actions::GameAction;
        use crate::types::identifiers::TrackedSetId;
        use crate::types::mana::ManaColor;
        use crate::types::resolution::{FrameKind, ResolutionFrame, ResolutionStateWire};
        let mut state = GameState::new_two_player(7);
        let white = make_colored_card(&mut state, 1, "White Card", ManaColor::White);
        let blue = make_colored_card(&mut state, 2, "Blue Card", ManaColor::Blue);
        let set_id = TrackedSetId(1);
        state.tracked_object_sets.insert(set_id, vec![white, blue]);
        state.next_tracked_set_id = 2;
        state.chain_tracked_set_id = Some(set_id);

        // Continuation: move the cards exiled this way (the chain tracked set,
        // `id: 0` sentinel) from Exile into the controller's hand. Mirrors
        // Portent's "put the rest of the exiled cards into your hand" tail.
        let continuation = ResolvedAbility::new(
            Effect::ChangeZoneAll {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                origin: Some(Zone::Exile),
                destination: Zone::Hand,
                target: TargetFilter::TrackedSet {
                    id: TrackedSetId(0),
                },
                enters_under: None,
                enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                enters_attacking: false,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                library_position: None,
                library_shuffle: Default::default(),
                random_order: false,
                host_restriction: None,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        let ability = ResolvedAbility {
            sub_ability: Some(Box::new(continuation)),
            ..ResolvedAbility::new(
                Effect::ForEachCategory {
                    category: crate::types::ability::IterationCategory::Color,
                    chooser: Chooser::Controller,
                    action: ForEachCategoryAction::ExileFromPool {
                        zone: Zone::Library,
                        up_to: true,
                    },
                },
                vec![],
                ObjectId(100),
                PlayerId(0),
            )
        };

        // Drive the whole chain through the real resolution pipeline so the
        // sub_ability is stashed as `pending_continuation` exactly as a cast
        // would (the parking happens because the first member parks a choice).
        let mut events = Vec::new();
        super::super::resolve_ability_chain(&mut state, &ability, &mut events, 0).unwrap();
        assert_eq!(
            state
                .resolution_stack
                .iter()
                .map(ResolutionFrame::kind)
                .collect::<Vec<_>>(),
            vec![
                FrameKind::AbilityContinuation,
                FrameKind::PerCategoryZoneChoice,
            ],
            "the category prompt must remain active above its deferred continuation"
        );
        let v2 = serde_json::to_value(ResolutionStateWire::from_game_state(state.clone()))
            .expect("real category prompt serializes as v2");
        state = serde_json::from_value::<ResolutionStateWire>(v2)
            .expect("real category prompt round-trips through the v2 wire")
            .into_game_state();

        // Exile each colored card at its member prompt (White then Blue).
        for expected in [white, blue] {
            match &state.waiting_for {
                WaitingFor::ChooseFromZoneChoice { cards, .. } => {
                    assert_eq!(cards, &vec![expected]);
                }
                other => panic!("expected ChooseFromZoneChoice, got {other:?}"),
            }
            crate::game::engine::apply(
                &mut state,
                PlayerId(0),
                GameAction::SelectCards {
                    cards: vec![expected],
                },
            )
            .unwrap();
        }

        // CR 608.2c: the iteration is disposed and resolution returned to
        // priority — NOT a dangling member prompt.
        assert!(
            state.active_per_category_zone_choice().is_none(),
            "iteration must be disposed"
        );
        assert!(
            matches!(state.waiting_for, WaitingFor::Priority { .. }),
            "resolution must return to priority after the continuation, got {:?}",
            state.waiting_for
        );
        // The continuation ran: both exiled cards are now in hand.
        for id in [white, blue] {
            assert_eq!(
                state.objects.get(&id).unwrap().zone,
                Zone::Hand,
                "continuation must move the cards exiled this way into hand; {id:?} not in hand"
            );
        }
    }

    /// CR 608.2c (Portent of Calamity): the free-cast node's gate "if you exiled
    /// four or more cards this way" reads the count of cards the per-card-type
    /// exile placed into the chain tracked set. This drives the REAL exile
    /// pipeline over four distinct card types and evaluates the PARSED gate (the
    /// condition the parser attaches to the `CastFromZone` node) against the
    /// resulting production-populated state — NOT a seeded set.
    ///
    /// Discrimination: exiling four cards opens the gate (`TrackedSetSize >= 4`),
    /// exiling three keeps it closed. Reverting the parser wiring
    /// (`parse_exiled_this_way_count`) drops the gate to `None`, so the
    /// `.expect(...)` below fails; without the gate the free cast would fire
    /// unconditionally and the three-card case could never be denied.
    ///
    /// `ChangeZoneAll` (the intervening "put the rest into your graveyard")
    /// never republishes a tracked set (grep: 0 `publish_*tracked_set` calls in
    /// `change_zone.rs`), so the exile set is still the most-recent set when the
    /// free-cast node's gate resolves — evaluating at exile-complete is
    /// equivalent to evaluating at the `CastFromZone` node.
    #[test]
    fn portent_free_cast_gate_reads_exiled_this_way_count() {
        use crate::parser::oracle_effect::parse_effect_chain;
        use crate::types::ability::{AbilityKind, Chooser, Effect};
        use crate::types::actions::GameAction;
        use crate::types::card_type::CoreType;
        use crate::types::identifiers::{CardId, TrackedSetId};

        const PORTENT: &str = "Reveal the top X cards of your library. For each card type, you may exile a card of that type from among them. Put the rest into your graveyard. You may cast a spell from among the exiled cards without paying its mana cost if you exiled four or more cards this way. Then put the rest of the exiled cards into your hand.";
        let def = parse_effect_chain(PORTENT, AbilityKind::Spell);
        let mut node = &def;
        let gate = loop {
            if matches!(&*node.effect, Effect::CastFromZone { .. }) {
                break node.condition.clone().expect(
                    "the free-cast node must carry the 'exiled four or more this way' gate",
                );
            }
            node = node
                .sub_ability
                .as_ref()
                .expect("Portent chain must reach a CastFromZone node");
        };

        let eval_after_exiling = |exile_count: usize| -> bool {
            let mut state = GameState::new_two_player(7);
            let types = [
                CoreType::Artifact,
                CoreType::Creature,
                CoreType::Enchantment,
                CoreType::Sorcery,
            ];
            let mut pool = Vec::new();
            for (i, ty) in types.iter().enumerate() {
                let id = create_object(
                    &mut state,
                    CardId(i as u64 + 1),
                    PlayerId(0),
                    format!("Card {i}"),
                    Zone::Library,
                );
                state.objects.get_mut(&id).unwrap().card_types.core_types = vec![*ty];
                pool.push(id);
            }
            // Producer (RevealTop) binding: the revealed pool as the chain set.
            let producer = TrackedSetId(1);
            state.tracked_object_sets.insert(producer, pool.clone());
            state.next_tracked_set_id = 2;
            state.chain_tracked_set_id = Some(producer);

            let ability = ResolvedAbility::new(
                Effect::ForEachCategory {
                    category: crate::types::ability::IterationCategory::CardType,
                    chooser: Chooser::Controller,
                    action: ForEachCategoryAction::ExileFromPool {
                        zone: Zone::Library,
                        up_to: true,
                    },
                },
                vec![],
                ObjectId(100),
                PlayerId(0),
            );
            let mut events = Vec::new();
            resolve_for_each_category(&mut state, &ability, &mut events).unwrap();

            // Exile the offered card at the first `exile_count` member prompts;
            // decline the remainder.
            let mut exiled = 0;
            while let WaitingFor::ChooseFromZoneChoice { cards, .. } = &state.waiting_for {
                let pick = if exiled < exile_count {
                    exiled += 1;
                    cards.clone()
                } else {
                    vec![]
                };
                crate::game::engine::apply(
                    &mut state,
                    PlayerId(0),
                    GameAction::SelectCards { cards: pick },
                )
                .unwrap();
            }

            let chain = state
                .chain_tracked_set_id
                .and_then(|id| state.tracked_object_sets.get(&id))
                .map(|s| s.len())
                .unwrap_or(0);
            assert_eq!(
                chain, exile_count,
                "the exile pipeline must leave exactly {exile_count} cards in the 'exiled this way' set"
            );

            super::super::evaluate_condition(&gate, &state, &ability)
        };

        assert!(
            eval_after_exiling(4),
            "exiling four cards this way must open the free-cast gate (TrackedSetSize >= 4)"
        );
        assert!(
            !eval_after_exiling(3),
            "exiling only three cards this way must keep the free-cast gate closed"
        );
    }

    /// CR 608.2c (review finding #2): when the player DECLINES every member,
    /// no card is exiled, so "the cards exiled this way" is the EMPTY set. A
    /// downstream continuation consuming the chain tracked set must therefore see
    /// nothing — it must NOT inherit the producer's revealed pool. Discriminating:
    /// declining both members leaves both cards in the library (continuation moved
    /// nothing into hand), and the chain tracked set is empty. Reverting the
    /// all-decline fresh-empty-set fix leaves the chain bound to the revealed pool
    /// and the continuation would scoop both revealed cards into hand.
    #[test]
    fn for_each_color_exile_all_decline_leaves_empty_tracked_set_for_continuation() {
        use crate::types::ability::TargetFilter;
        use crate::types::actions::GameAction;
        use crate::types::game_state::PendingContinuation;
        use crate::types::identifiers::TrackedSetId;
        use crate::types::mana::ManaColor;
        let mut state = GameState::new_two_player(7);
        let white = make_colored_card(&mut state, 1, "White Card", ManaColor::White);
        let blue = make_colored_card(&mut state, 2, "Blue Card", ManaColor::Blue);
        // The producer (RevealUntil/RevealTop) already published the revealed pool
        // as the resolution chain's tracked set. `resolve_for_each_category` is the
        // sub-effect; the depth-0 chain reset already happened upstream, so the
        // producer binding is live here (this models the real RevealTop → ForEach
        // chain rather than re-entering at depth 0, which would wipe the binding).
        let producer_set = TrackedSetId(1);
        state
            .tracked_object_sets
            .insert(producer_set, vec![white, blue]);
        state.next_tracked_set_id = 2;
        state.chain_tracked_set_id = Some(producer_set);

        // Continuation: "put the rest of the exiled cards into your hand" — move
        // the cards exiled this way (chain tracked set, `id: 0` sentinel) from
        // the library into hand. Installed as the parked continuation exactly as
        // the chain machinery stashes a sub_ability when the iteration parks.
        let continuation = ResolvedAbility::new(
            Effect::ChangeZoneAll {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                origin: Some(Zone::Library),
                destination: Zone::Hand,
                target: TargetFilter::TrackedSet {
                    id: TrackedSetId(0),
                },
                enters_under: None,
                enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                enters_attacking: false,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                library_position: None,
                library_shuffle: Default::default(),
                random_order: false,
                host_restriction: None,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        state.park_ability_continuation(PendingContinuation::new(Box::new(continuation), &state));

        let ability = ResolvedAbility::new(
            Effect::ForEachCategory {
                category: crate::types::ability::IterationCategory::Color,
                chooser: Chooser::Controller,
                action: ForEachCategoryAction::ExileFromPool {
                    zone: Zone::Library,
                    up_to: true,
                },
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve_for_each_category(&mut state, &ability, &mut events).unwrap();

        // Decline both member prompts (empty selection each).
        for _ in 0..2 {
            assert!(
                matches!(state.waiting_for, WaitingFor::ChooseFromZoneChoice { .. }),
                "expected a member prompt, got {:?}",
                state.waiting_for
            );
            crate::game::engine::apply(
                &mut state,
                PlayerId(0),
                GameAction::SelectCards { cards: vec![] },
            )
            .unwrap();
        }

        // The continuation ran (resolution returned to priority).
        assert!(
            matches!(state.waiting_for, WaitingFor::Priority { .. }),
            "resolution must return to priority, got {:?}",
            state.waiting_for
        );
        // Nothing was exiled, so the continuation over "the cards exiled this
        // way" must move nothing: both cards stay in the library. If the chain
        // set still pointed at the producer's revealed pool (the bug), the
        // ChangeZoneAll would have scooped both cards into hand.
        for id in [white, blue] {
            assert_eq!(
                state.objects.get(&id).unwrap().zone,
                Zone::Library,
                "declined card {id:?} must stay put — continuation saw an empty exiled set"
            );
        }
        // The chain tracked set the continuation read is empty (a fresh empty
        // set), not the producer's revealed pool. (`ChangeZoneAll` consumes/
        // removes the set it reads, so an absent binding here also satisfies
        // "empty exiled set".)
        let chain_cards = state
            .chain_tracked_set_id
            .and_then(|id| state.tracked_object_sets.get(&id))
            .cloned()
            .unwrap_or_default();
        assert!(
            chain_cards.is_empty(),
            "all-decline must leave an empty 'cards exiled this way' set, got {chain_cards:?}"
        );
    }

    /// CR 205.2a (review finding #3): the `CardType` member set must offer EVERY
    /// printed card type, including Battle and Kindred. With a Battle card and a
    /// Creature card in the revealed pool, iterating `CardType` must reach a
    /// Battle member prompt that offers the Battle card. Reverting to the
    /// seven-main-type list (no Battle/Kindred) makes the Battle card permanently
    /// ineligible and this assertion fails.
    #[test]
    fn for_each_card_type_offers_battle_member() {
        use crate::types::actions::GameAction;
        use crate::types::card_type::CoreType;
        use crate::types::identifiers::TrackedSetId;
        let mut state = GameState::new_two_player(7);
        let battle = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Invasion of Battle".to_string(),
            Zone::Library,
        );
        state
            .objects
            .get_mut(&battle)
            .unwrap()
            .card_types
            .core_types = vec![CoreType::Battle];
        let creature = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Bear".to_string(),
            Zone::Library,
        );
        state
            .objects
            .get_mut(&creature)
            .unwrap()
            .card_types
            .core_types = vec![CoreType::Creature];
        let set_id = TrackedSetId(1);
        state
            .tracked_object_sets
            .insert(set_id, vec![battle, creature]);
        state.next_tracked_set_id = 2;
        state.chain_tracked_set_id = Some(set_id);

        let ability = ResolvedAbility::new(
            Effect::ForEachCategory {
                category: crate::types::ability::IterationCategory::CardType,
                chooser: Chooser::Controller,
                action: ForEachCategoryAction::ExileFromPool {
                    zone: Zone::Library,
                    up_to: true,
                },
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve_for_each_category(&mut state, &ability, &mut events).unwrap();

        // Walk every member prompt; record that a member offered the Battle card.
        let mut battle_offered = false;
        let mut creature_offered = false;
        while let WaitingFor::ChooseFromZoneChoice { cards, .. } = &state.waiting_for {
            if cards == &vec![battle] {
                battle_offered = true;
            }
            if cards == &vec![creature] {
                creature_offered = true;
            }
            // Decline each member to advance the iteration.
            crate::game::engine::apply(
                &mut state,
                PlayerId(0),
                GameAction::SelectCards { cards: vec![] },
            )
            .unwrap();
        }
        assert!(
            battle_offered,
            "a Battle member prompt must offer the Battle card (CR 205.2a)"
        );
        assert!(
            creature_offered,
            "a Creature member prompt must offer the Creature card"
        );
    }

    /// CR 205.2a + CR 308.1: Kindred is a distinct 9th card-type member of the
    /// for-each-card-type iteration. A Kindred Sorcery (core types {Kindred,
    /// Sorcery}) is exilable at BOTH the dedicated Kindred member and the Sorcery
    /// member; per CR 308.1 ("each kindred card has another card type") a kindred
    /// card always carries a second card type. This test drives the real
    /// for-each-card-type chain over a pool of one Kindred Sorcery + one plain
    /// Sorcery and asserts:
    ///   1. There are TWO distinct member prompts that can hold a Sorcery — the
    ///      Kindred member (offers only the Kindred Sorcery) and the Sorcery member.
    ///   2. Exiling at the Kindred prompt removes the Kindred Sorcery from the
    ///      pool (zone filter), so the later Sorcery prompt offers only the OTHER,
    ///      plain Sorcery — exiling there too lands TWO different cards in the
    ///      chain tracked set.
    ///   3. NEGATIVE: the plain Sorcery is NEVER offered at the Kindred member.
    ///
    /// Revert-fail: removing `TypeFilter::Kindred` from
    /// `IterationCategory::member_filters()` collapses the two Sorcery-bearing
    /// members into one (the Sorcery member). With `up_to = 1` per member, the
    /// Kindred Sorcery can then be exiled at most once and the plain Sorcery at
    /// most once — but the iteration would never present a Kindred prompt, so the
    /// `kindred_prompt_seen` assertion and the `exiled.len() == 2` assertion both
    /// fail. (Observed: with the variant removed from the member list the test
    /// FAILS at `kindred_prompt_seen`; restored, it PASSES.)
    #[test]
    fn for_each_card_type_offers_kindred_member_distinct_from_cotype() {
        use crate::types::actions::GameAction;
        use crate::types::card_type::CoreType;
        use crate::types::identifiers::TrackedSetId;
        let mut state = GameState::new_two_player(7);

        // A Kindred Sorcery — core types {Kindred, Sorcery} (the current-rules
        // shape, mirroring the card_db "Elf Rite" fixture). Matches BOTH the
        // Kindred member and the Sorcery member.
        let kindred_sorcery = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Kindred Sorcery".to_string(),
            Zone::Library,
        );
        state
            .objects
            .get_mut(&kindred_sorcery)
            .unwrap()
            .card_types
            .core_types = vec![CoreType::Kindred, CoreType::Sorcery];

        // A plain Sorcery — matches ONLY the Sorcery member.
        let plain_sorcery = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Plain Sorcery".to_string(),
            Zone::Library,
        );
        state
            .objects
            .get_mut(&plain_sorcery)
            .unwrap()
            .card_types
            .core_types = vec![CoreType::Sorcery];

        let set_id = TrackedSetId(1);
        state
            .tracked_object_sets
            .insert(set_id, vec![kindred_sorcery, plain_sorcery]);
        state.next_tracked_set_id = 2;
        state.chain_tracked_set_id = Some(set_id);

        let ability = ResolvedAbility::new(
            Effect::ForEachCategory {
                category: crate::types::ability::IterationCategory::CardType,
                chooser: Chooser::Controller,
                action: ForEachCategoryAction::ExileFromPool {
                    zone: Zone::Library,
                    up_to: true,
                },
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve_for_each_category(&mut state, &ability, &mut events).unwrap();

        // Walk every member prompt in CR 205.2a order. The Kindred member (a
        // distinct prompt) must offer ONLY the Kindred Sorcery — never the plain
        // Sorcery (the negative case). The Sorcery member is a SEPARATE prompt;
        // by the time it is reached the Kindred Sorcery has left the library, so
        // it offers only the plain Sorcery. Exile at every prompt that has a card.
        let mut kindred_prompt_seen = false;
        let mut sorcery_prompt_seen = false;
        let mut kindred_sorcery_exiled_at_kindred_prompt = false;
        let mut plain_sorcery_exiled_at_sorcery_prompt = false;
        while let WaitingFor::ChooseFromZoneChoice { cards, .. } = &state.waiting_for {
            let offered = cards.clone();
            // A prompt that offers the Kindred Sorcery while it is still in the
            // library is the Kindred member (the Sorcery member only ever sees it
            // after it has been exiled at the Kindred member, i.e. never).
            let to_exile = if offered == vec![kindred_sorcery] {
                kindred_prompt_seen = true;
                // NEGATIVE: the Kindred member must NOT offer the plain Sorcery.
                assert!(
                    !offered.contains(&plain_sorcery),
                    "plain Sorcery (no Kindred type) must NOT be offered at the Kindred member"
                );
                kindred_sorcery_exiled_at_kindred_prompt = true;
                vec![kindred_sorcery]
            } else if offered == vec![plain_sorcery] {
                sorcery_prompt_seen = true;
                plain_sorcery_exiled_at_sorcery_prompt = true;
                vec![plain_sorcery]
            } else {
                // Any other member with an unexpected offer: decline.
                vec![]
            };
            crate::game::engine::apply(
                &mut state,
                PlayerId(0),
                GameAction::SelectCards { cards: to_exile },
            )
            .unwrap();
        }

        assert!(
            kindred_prompt_seen,
            "a distinct Kindred member prompt (CR 308.1) must offer the Kindred Sorcery"
        );
        assert!(
            sorcery_prompt_seen,
            "a distinct Sorcery member prompt must offer the remaining plain Sorcery"
        );
        assert!(
            kindred_sorcery_exiled_at_kindred_prompt,
            "the Kindred Sorcery was exiled at the Kindred member"
        );
        assert!(
            plain_sorcery_exiled_at_sorcery_prompt,
            "the plain Sorcery was exiled at the (separate) Sorcery member"
        );

        // Both cards were exiled — by two different prompts.
        assert_eq!(
            state.objects.get(&kindred_sorcery).unwrap().zone,
            Zone::Exile,
            "Kindred Sorcery exiled at the Kindred member"
        );
        assert_eq!(
            state.objects.get(&plain_sorcery).unwrap().zone,
            Zone::Exile,
            "plain Sorcery exiled at the Sorcery member"
        );

        // The chain tracked set holds exactly the two distinct exiled cards.
        // Reverting the Kindred member from `member_filters()` caps the exile at
        // one card (only the Sorcery member would remain, up_to = 1), so this
        // length assertion flips to <= 1 and the test fails.
        let chain_id = state
            .chain_tracked_set_id
            .expect("chain tracked set rebound to the exiled cards");
        let exiled = state.tracked_object_sets.get(&chain_id).unwrap();
        assert_eq!(
            exiled.len(),
            2,
            "two distinct cards exiled by two distinct member prompts, got {exiled:?}"
        );
        assert!(exiled.contains(&kindred_sorcery));
        assert!(exiled.contains(&plain_sorcery));
    }

    /// CR 608.2c (MED #4093): the FIRST resolution of a per-player
    /// `ChooseFromZone` iteration must rebind a fresh (possibly empty) chain
    /// tracked set EVEN when that first player declines. Otherwise an earlier
    /// same-chain producer's tracked set stays bound, and a downstream
    /// `ChangeZoneAll { TrackedSet }` over-acts on the prior producer's objects
    /// instead of this iteration's (empty) picks.
    ///
    /// REVERT PROBE: restore the original `if chosen.is_empty() { accumulated }`
    /// branch and the first decline does NOT rebind — `chain_tracked_set_id`
    /// stays pointed at `prior` (the non-empty producer set), so the two
    /// assertions below (fresh id distinct from `prior`; bound set size 0) both
    /// fail.
    #[test]
    fn per_player_first_decline_rebinds_fresh_empty_tracked_set() {
        let mut state = GameState::new_two_player(42);

        // An earlier SAME-CHAIN producer published a NON-EMPTY tracked set and
        // bound the chain to it (e.g. Breach the Multiverse's preceding mill).
        let prior = TrackedSetId(state.next_tracked_set_id);
        state.next_tracked_set_id += 1;
        state
            .tracked_object_sets
            .insert(prior, vec![ObjectId(7), ObjectId(8)]);
        state.chain_tracked_set_id = Some(prior);

        // A per-player ChooseFromZone whose first (and only) player will decline.
        let ability = ResolvedAbility::new(
            Effect::ChooseFromZone {
                count: 1,
                zone: Zone::Battlefield,
                additional_zones: Vec::new(),
                zone_owner: ZoneOwner::Each(PerPlayerScope::OtherPlayers),
                filter: None,
                chooser: Chooser::Controller.into(),
                candidate_source: crate::types::ability::ZoneChoiceCandidateSource::Legacy,
                reciprocal_role: None,
                gather_role: None,
                up_to: true,
                constraint: None,
                selection: crate::types::ability::CardSelectionMode::Chosen,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        // First resolution: no players left to prompt afterwards, accumulated=false.
        state.push_per_player_zone_choice(crate::types::game_state::PendingPerPlayerZoneChoice {
            prior_choices: Default::default(),
            completed_players: Vec::new(),
            deferred_substitutes: Default::default(),
            ability: Box::new(ability),
            remaining_players: vec![],
            accumulated: false,
            current: Some(PlayerId(1)),
            nominee: None,
            tracked_pool: None,
            choice_result: None,
        });

        let mut events = Vec::new();
        install_test_carrier(&mut state, ObjectId(100), PlayerId(0));
        // The first player DECLINES — an empty "up to one" pick.
        drain_active_per_player_zone_choice(&mut state, Some((PlayerId(1), &[])), &mut events);
        assert!(events.iter().any(|event| matches!(
            event,
            GameEvent::EffectResolved {
                kind: EffectKind::ChooseFromZone,
                ..
            }
        )));

        let bound = state
            .chain_tracked_set_id
            .expect("a fresh chain tracked set must be bound after the first decline");
        assert_ne!(
            bound, prior,
            "the first decline must rebind to a FRESH set, not stay on the prior producer's set"
        );
        assert_eq!(
            state.tracked_object_sets.get(&bound),
            Some(&vec![]),
            "the fresh per-player set must be empty (everyone declined)"
        );
        // The prior producer's set is untouched (still holds its two objects), so
        // a downstream ChangeZoneAll { TrackedSet } reads the empty fresh set.
        assert_eq!(
            state.tracked_object_sets.get(&prior),
            Some(&vec![ObjectId(7), ObjectId(8)]),
            "the prior producer's set must be untouched, never inherited by the iteration"
        );
    }

    /// CR 101.4 + CR 608.2c (MED #4093): the FIRST resolution of a per-player
    /// `ChooseFromZone` iteration must rebind a fresh (possibly empty) chain
    /// tracked set EVEN when NO iterated player has an eligible candidate (the
    /// loop exhausts in `prompt_next_each_player` with zero prompts ever parked).
    /// This is the no-prompt sibling of
    /// `per_player_first_decline_rebinds_fresh_empty_tracked_set` (which reaches
    /// the rebind via the drain path). Here the entry is `resolve`, which
    /// dispatches `EachOpponent` straight into `prompt_next_each_player` with
    /// `accumulated == false`; every opponent zone is empty so the loop exhausts.
    ///
    /// REVERT PROBE: remove the new `if !accumulated { publish_fresh_tracked_set }`
    /// call on the exhaustion branch and `chain_tracked_set_id` stays pointed at
    /// `prior` (the non-empty producer set) — both `assert_ne!(bound, prior)` and
    /// the empty-set assertion below fail (the bound set would hold `prior`'s two
    /// objects).
    #[test]
    fn per_player_no_eligible_player_rebinds_fresh_empty_tracked_set() {
        let mut state = GameState::new_two_player(42);

        // An earlier SAME-CHAIN producer published a NON-EMPTY tracked set and
        // bound the chain to it (e.g. Breach the Multiverse's preceding mill).
        let prior = TrackedSetId(state.next_tracked_set_id);
        state.next_tracked_set_id += 1;
        state
            .tracked_object_sets
            .insert(prior, vec![ObjectId(7), ObjectId(8)]);
        state.chain_tracked_set_id = Some(prior);

        // A per-OPPONENT ChooseFromZone scanning the battlefield. The only
        // opponent of PlayerId(0) is PlayerId(1), whose battlefield is empty in a
        // fresh two-player state, so `collect_player_zone_cards` yields nothing for
        // every iterated player and `prompt_next_each_player` exhausts WITHOUT
        // parking a single prompt (the no-eligible-anyone path).
        let ability = ResolvedAbility::new(
            Effect::ChooseFromZone {
                count: 1,
                zone: Zone::Battlefield,
                additional_zones: Vec::new(),
                zone_owner: ZoneOwner::Each(PerPlayerScope::OtherPlayers),
                filter: None,
                chooser: Chooser::Controller.into(),
                candidate_source: crate::types::ability::ZoneChoiceCandidateSource::Legacy,
                reciprocal_role: None,
                gather_role: None,
                up_to: true,
                constraint: None,
                selection: crate::types::ability::CardSelectionMode::Chosen,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );

        let mut events = Vec::new();
        // The choice resolves inside its own carrier (admission precedes the
        // empty-pool exit). With accumulated=false and no opponent eligible,
        // the iteration takes its exhaustion branch.
        install_test_carrier(&mut state, ObjectId(100), PlayerId(0));
        resolve(&mut state, &ability, &mut events).unwrap();

        // No interactive prompt was raised (the loop never parked one).
        assert!(
            !matches!(state.waiting_for, WaitingFor::ChooseFromZoneChoice { .. }),
            "no prompt must be parked when no iterated player is eligible, got {:?}",
            state.waiting_for
        );

        let bound = state
            .chain_tracked_set_id
            .expect("a fresh chain tracked set must be bound after the no-eligible exhaustion");
        assert_ne!(
            bound, prior,
            "the no-eligible exhaustion must rebind to a FRESH set, not stay on the prior producer's set"
        );
        assert_eq!(
            state.tracked_object_sets.get(&bound),
            Some(&vec![]),
            "the fresh per-player set must be empty (no player was eligible)"
        );
        // The prior producer's set is untouched, so a downstream
        // ChangeZoneAll { TrackedSet } reads the empty fresh set, not these objects.
        assert_eq!(
            state.tracked_object_sets.get(&prior),
            Some(&vec![ObjectId(7), ObjectId(8)]),
            "the prior producer's set must be untouched, never inherited by the iteration"
        );
    }

    /// CR 101.4 + CR 608.2c: An initial each-player zone choice that pauses
    /// before its trailing instruction is discovered must retain that prompt as
    /// the active child. The continuation is its immediate parent, so the real
    /// SelectCards path drains both players before the tracked-set rider runs.
    ///
    /// REVERT PROBE: pushing the continuation above the active per-player frame
    /// makes the first action take the ordinary choice path instead, leaving the
    /// second player's frame orphaned and these hand assertions false.
    #[test]
    fn per_player_zone_choice_keeps_continuation_below_active_prompt() {
        use crate::types::actions::GameAction;
        use crate::types::resolution::{FrameKind, ResolutionFrame, ResolutionStateWire};

        let mut state = GameState::new_two_player(19);
        let first = create_object(
            &mut state,
            CardId(19),
            PlayerId(0),
            "First graveyard card".to_string(),
            Zone::Graveyard,
        );
        let second = create_object(
            &mut state,
            CardId(20),
            PlayerId(1),
            "Second graveyard card".to_string(),
            Zone::Graveyard,
        );
        let continuation = ResolvedAbility::new(
            Effect::ChangeZoneAll {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                origin: Some(Zone::Graveyard),
                destination: Zone::Hand,
                target: TargetFilter::TrackedSet {
                    id: TrackedSetId(0),
                },
                enters_under: None,
                enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                enters_attacking: false,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                library_position: None,
                library_shuffle: Default::default(),
                random_order: false,
                host_restriction: None,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        let ability = ResolvedAbility {
            sub_ability: Some(Box::new(continuation)),
            ..ResolvedAbility::new(
                Effect::ChooseFromZone {
                    count: 1,
                    zone: Zone::Graveyard,
                    additional_zones: Vec::new(),
                    zone_owner: ZoneOwner::Each(PerPlayerScope::AllPlayers),
                    filter: None,
                    chooser: Chooser::Controller.into(),
                    candidate_source: crate::types::ability::ZoneChoiceCandidateSource::Legacy,
                    reciprocal_role: None,
                    gather_role: None,
                    up_to: false,
                    constraint: None,
                    selection: crate::types::ability::CardSelectionMode::Chosen,
                },
                vec![],
                ObjectId(100),
                PlayerId(0),
            )
        };

        let mut events = Vec::new();
        install_test_carrier(&mut state, ObjectId(100), PlayerId(0));
        super::super::resolve_ability_chain(&mut state, &ability, &mut events, 0).unwrap();
        assert_eq!(
            state
                .resolution_stack
                .iter()
                .map(ResolutionFrame::kind)
                .collect::<Vec<_>>(),
            vec![
                FrameKind::AbilityContinuation,
                FrameKind::PerPlayerZoneChoice,
            ],
            "the per-player prompt must remain active above its deferred continuation"
        );
        let v2 = serde_json::to_value(ResolutionStateWire::from_game_state(state.clone()))
            .expect("real per-player prompt serializes as v2");
        state = serde_json::from_value::<ResolutionStateWire>(v2)
            .expect("real per-player prompt round-trips through the v2 wire")
            .into_game_state();

        // CR 101.4c: the controller orders the two choices; choose P1 first.
        answer_order_prompt(&mut state, PlayerId(1));
        for expected in [second, first] {
            match &state.waiting_for {
                WaitingFor::ChooseFromZoneChoice { cards, .. } => {
                    assert_eq!(cards, &vec![expected]);
                }
                other => panic!("expected per-player ChooseFromZoneChoice, got {other:?}"),
            }
            crate::game::engine::apply(
                &mut state,
                PlayerId(0),
                GameAction::SelectCards {
                    cards: vec![expected],
                },
            )
            .expect("the production choice action must advance the per-player iteration");
        }

        assert!(state.active_per_player_zone_choice().is_none());
        assert!(state.active_ability_continuation().is_none());
        assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
        assert_eq!(state.objects.get(&first).unwrap().zone, Zone::Hand);
        assert_eq!(state.objects.get(&second).unwrap().zone, Zone::Hand);
    }

    fn each_player_choice_with_gain_life_tail(source: ObjectId) -> ResolvedAbility {
        let tail = ResolvedAbility::new(
            Effect::GainLife {
                amount: crate::types::ability::QuantityExpr::Fixed { value: 1 },
                player: TargetFilter::Controller,
            },
            vec![],
            source,
            PlayerId(0),
        );
        ResolvedAbility {
            sub_ability: Some(Box::new(tail)),
            ..ResolvedAbility::new(
                Effect::ChooseFromZone {
                    count: 1,
                    zone: Zone::Graveyard,
                    additional_zones: Vec::new(),
                    zone_owner: ZoneOwner::Each(PerPlayerScope::AllPlayers),
                    filter: None,
                    chooser: Chooser::Controller.into(),
                    candidate_source: crate::types::ability::ZoneChoiceCandidateSource::Legacy,
                    reciprocal_role: None,
                    gather_role: None,
                    up_to: false,
                    constraint: None,
                    selection: crate::types::ability::CardSelectionMode::Chosen,
                },
                vec![],
                source,
                PlayerId(0),
            )
        }
    }

    #[test]
    fn repeat_for_parks_below_complete_per_player_choice_child_stack() {
        // CR 608.2c + CR 101.4: a repeated iteration owns both the deferred
        // continuation and the active each-player prompt. Its repeat frame must
        // be below that complete two-frame child stack.
        use crate::types::actions::GameAction;
        use crate::types::resolution::{FrameKind, ResolutionFrame};

        let mut state = GameState::new_two_player(31);
        let first = create_object(
            &mut state,
            CardId(31),
            PlayerId(0),
            "First repeat choice".to_string(),
            Zone::Graveyard,
        );
        let second = create_object(
            &mut state,
            CardId(32),
            PlayerId(1),
            "Second repeat choice".to_string(),
            Zone::Graveyard,
        );
        let mut ability = each_player_choice_with_gain_life_tail(ObjectId(310));
        ability.repeat_for = Some(crate::types::ability::QuantityExpr::Fixed { value: 2 });
        let mut events = Vec::new();
        install_test_carrier(&mut state, ObjectId(310), PlayerId(0));

        super::super::resolve_ability_chain(&mut state, &ability, &mut events, 0)
            .expect("first repeat iteration parks on the first player choice");
        assert_eq!(
            state
                .resolution_stack
                .iter()
                .map(ResolutionFrame::kind)
                .collect::<Vec<_>>(),
            vec![
                FrameKind::RepeatFor,
                FrameKind::AbilityContinuation,
                FrameKind::PerPlayerZoneChoice,
            ],
            "repeat-for must be below its entire per-player child stack"
        );

        for _iteration in 0..2 {
            // CR 101.4c: the controller orders each iteration's two choices.
            answer_order_prompt(&mut state, PlayerId(1));
            for expected in [second, first] {
                match &state.waiting_for {
                    WaitingFor::ChooseFromZoneChoice { cards, .. } => {
                        assert_eq!(cards, &vec![expected]);
                    }
                    other => panic!("expected per-player ChooseFromZoneChoice, got {other:?}"),
                }
                crate::game::engine::apply(
                    &mut state,
                    PlayerId(0),
                    GameAction::SelectCards {
                        cards: vec![expected],
                    },
                )
                .expect("each production choice action advances the repeat iteration");
            }
        }

        assert_eq!(state.players[0].life, 22, "one tail per repeat iteration");
        assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
        assert!(state.resolution_stack.is_empty());
    }

    #[test]
    fn repeat_until_parks_below_complete_per_player_choice_child_stack() {
        // CR 107.1c + CR 608.2c + CR 101.4: the repeat-until owner must wait
        // for both player choices and their shared continuation before it raises
        // the repeat decision.
        use crate::types::actions::GameAction;
        use crate::types::resolution::{FrameKind, ResolutionFrame};

        let mut state = GameState::new_two_player(32);
        let first = create_object(
            &mut state,
            CardId(33),
            PlayerId(0),
            "First repeat-until choice".to_string(),
            Zone::Graveyard,
        );
        let second = create_object(
            &mut state,
            CardId(34),
            PlayerId(1),
            "Second repeat-until choice".to_string(),
            Zone::Graveyard,
        );
        let mut ability = each_player_choice_with_gain_life_tail(ObjectId(320));
        ability.repeat_until = Some(crate::types::ability::RepeatContinuation::ControllerChoice);
        let mut events = Vec::new();
        install_test_carrier(&mut state, ObjectId(320), PlayerId(0));

        super::super::resolve_ability_chain(&mut state, &ability, &mut events, 0)
            .expect("repeat-until iteration parks on the first player choice");
        assert_eq!(
            state
                .resolution_stack
                .iter()
                .map(ResolutionFrame::kind)
                .collect::<Vec<_>>(),
            vec![
                FrameKind::RepeatUntil,
                FrameKind::AbilityContinuation,
                FrameKind::PerPlayerZoneChoice,
            ],
            "repeat-until must be below its entire per-player child stack"
        );

        answer_order_prompt(&mut state, PlayerId(1));
        for expected in [second, first] {
            crate::game::engine::apply(
                &mut state,
                PlayerId(0),
                GameAction::SelectCards {
                    cards: vec![expected],
                },
            )
            .expect("each production choice action advances the paused process");
        }

        assert_eq!(
            state.players[0].life, 21,
            "the deferred tail resolves first"
        );
        assert!(matches!(
            state.waiting_for,
            WaitingFor::RepeatDecision { .. }
        ));
        assert!(state.resolution_stack.is_empty());
        crate::game::engine::apply(
            &mut state,
            PlayerId(0),
            GameAction::DecideOptionalEffect { accept: false },
        )
        .expect("declining the production repeat prompt completes the resolution");
        assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
    }

    // -----------------------------------------------------------------------
    // Resolution carrier admission and departure (CR 608.2, CR 800.4a)
    // -----------------------------------------------------------------------

    use crate::types::format::FormatConfig;
    use crate::types::game_state::{PendingContinuation, StackEntry, StackEntryKind};

    fn carrier_entry(id: ObjectId, source: ObjectId, controller: PlayerId) -> StackEntry {
        StackEntry {
            id,
            source_id: source,
            controller,
            kind: StackEntryKind::ActivatedAbility {
                source_id: source,
                ability: Box::new(ResolvedAbility::new(
                    Effect::NoOp,
                    vec![],
                    source,
                    controller,
                )),
            },
        }
    }

    /// Install a resolution carrier for `source`'s occurrence, as
    /// `stack::resolve_top` does when it begins resolving a stack entry.
    fn install_test_carrier(
        state: &mut GameState,
        source: ObjectId,
        controller: PlayerId,
    ) -> ObjectId {
        let id = ObjectId(90_000 + source.0);
        crate::game::stack::begin_resolving_stack_entry(
            state,
            carrier_entry(id, source, controller),
            None,
        )
        .expect("no carrier is installed yet");
        id
    }

    /// CR 101.4c: answer the controller's order prompt through the production
    /// action.
    fn answer_order_prompt(state: &mut GameState, next: PlayerId) {
        match &state.waiting_for {
            WaitingFor::ChooseFromZoneOpponentChooser {
                purpose: ZoneOpponentChooserPurpose::PerPlayerChoiceOrder,
                candidates,
                ..
            } => assert!(
                candidates.contains(&next),
                "{next:?} must be orderable: {candidates:?}"
            ),
            other => panic!("expected the controller's order prompt, got {other:?}"),
        }
        crate::game::engine::apply(
            state,
            PlayerId(0),
            crate::types::actions::GameAction::ChooseZoneOpponentChooser { opponent: next },
        )
        .expect("a legal order pick is accepted");
    }

    fn per_opponent_battlefield_choice(source: ObjectId, controller: PlayerId) -> ResolvedAbility {
        ResolvedAbility::new(
            Effect::ChooseFromZone {
                count: 1,
                zone: Zone::Battlefield,
                additional_zones: Vec::new(),
                zone_owner: ZoneOwner::Each(PerPlayerScope::Opponents),
                filter: None,
                chooser: Chooser::Controller.into(),
                candidate_source: crate::types::ability::ZoneChoiceCandidateSource::Legacy,
                reciprocal_role: None,
                gather_role: None,
                up_to: false,
                constraint: None,
                selection: crate::types::ability::CardSelectionMode::Chosen,
            },
            vec![],
            source,
            controller,
        )
    }

    fn shared_choice(source: ObjectId) -> ResolvedAbility {
        ResolvedAbility::new(
            Effect::ChooseFromZone {
                count: 1,
                zone: Zone::Battlefield,
                additional_zones: vec![],
                zone_owner: ZoneOwner::AllOwners,
                filter: None,
                chooser: ZoneChoiceChooser::Each(
                    crate::types::ability::DistributedZoneChoice::Scope(PerPlayerScope::AllPlayers),
                ),
                candidate_source: ZoneChoiceCandidateSource::Direct,
                reciprocal_role: None,
                gather_role: None,
                up_to: true,
                constraint: None,
                selection: CardSelectionMode::Chosen,
            },
            vec![],
            source,
            PlayerId(0),
        )
    }

    #[test]
    fn shared_choice_rejects_foreign_shapes_on_entry_and_restore() {
        let mut state = GameState::new_two_player(42);
        let source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Permanent".into(),
            Zone::Battlefield,
        );
        let valid = shared_choice(source);
        install_test_carrier(&mut state, source, PlayerId(0));
        let mut parked = state.clone();
        super::super::resolve_ability_chain(&mut parked, &valid, &mut vec![], 0).unwrap();
        migrate_legacy_per_player_frame_on_restore(&mut parked).unwrap();
        assert!(parked
            .active_per_player_zone_choice()
            .unwrap()
            .current
            .is_some());
        let mut missing = parked.clone();
        let mut frame = missing
            .take_active_per_player_zone_choice()
            .unwrap()
            .unwrap();
        frame.current = None;
        missing.push_per_player_zone_choice(frame);
        let refusal = migrate_legacy_per_player_frame_on_restore(&mut missing).unwrap_err();
        assert!(
            crate::types::game_state::is_incompatible_save_refusal(&refusal),
            "{refusal}"
        );
        for mutation in 0..10 {
            let mut invalid = valid.clone();
            let Effect::ChooseFromZone {
                chooser,
                zone,
                count,
                additional_zones,
                selection,
                candidate_source,
                reciprocal_role,
                gather_role,
                constraint,
                ..
            } = &mut invalid.effect
            else {
                unreachable!()
            };
            match mutation {
                0 => {
                    *chooser = ZoneChoiceChooser::Each(
                        crate::types::ability::DistributedZoneChoice::Scope(
                            PerPlayerScope::OtherPlayers,
                        ),
                    )
                }
                1 => {
                    *chooser = ZoneChoiceChooser::Each(
                        crate::types::ability::DistributedZoneChoice::Scope(
                            PerPlayerScope::Opponents,
                        ),
                    )
                }
                2 => *zone = Zone::Graveyard,
                3 => *count = 2,
                4 => additional_zones.push(Zone::Exile),
                5 => *selection = CardSelectionMode::Random,
                6 => *candidate_source = ZoneChoiceCandidateSource::Tracked,
                7 => *reciprocal_role = Some(ReciprocalZoneChoiceRole::Produce),
                8 => *gather_role = Some(ZoneChoiceGatherRole::Opens),
                _ => {
                    *constraint = Some(ChooseFromZoneConstraint::DistinctCardTypes {
                        categories: vec![CoreType::Creature],
                    })
                }
            }
            let mut attempt = state.clone();
            let before = (
                rng_position(&attempt),
                tracked_sets_snapshot(&attempt),
                attempt.waiting_for.clone(),
            );
            let mut events = vec![];
            assert!(
                super::super::resolve_ability_chain(&mut attempt, &invalid, &mut events, 0)
                    .is_err()
            );
            assert!(events.is_empty());
            assert_eq!(
                (
                    rng_position(&attempt),
                    tracked_sets_snapshot(&attempt),
                    attempt.waiting_for.clone()
                ),
                before
            );
            let mut attempt = parked.clone();
            let mut frame = attempt
                .take_active_per_player_zone_choice()
                .unwrap()
                .unwrap();
            frame.ability.effect = invalid.effect;
            attempt.push_per_player_zone_choice(frame);
            assert!(migrate_legacy_per_player_frame_on_restore(&mut attempt).is_err());
        }
    }

    #[test]
    fn shared_direct_pool_ignores_earlier_targets_and_publishes_a_fresh_union() {
        for (available, pick) in [(false, false), (true, false), (true, true)] {
            let mut state = GameState::new_two_player(42);
            let old = create_object(
                &mut state,
                CardId(1),
                PlayerId(0),
                "Previous".into(),
                Zone::Graveyard,
            );
            let candidate = available.then(|| {
                create_object(
                    &mut state,
                    CardId(2),
                    PlayerId(1),
                    "Live permanent".into(),
                    Zone::Battlefield,
                )
            });
            let prior = TrackedSetId(15);
            let fresh = TrackedSetId(16);
            state.chain_tracked_set_id = Some(prior);
            state.tracked_object_sets.insert(prior, vec![old]);
            state.next_tracked_set_id = fresh.0;
            let mut ability = shared_choice(old);
            ability.targets = vec![TargetRef::Object(old)];
            install_test_carrier(&mut state, old, PlayerId(0));
            resolve(&mut state, &ability, &mut vec![]).unwrap();
            if let Some(candidate) = candidate {
                for seat in [PlayerId(0), PlayerId(1)] {
                    assert!(
                        matches!(&state.waiting_for,WaitingFor::ChooseFromZoneChoice{player,cards,..} if *player==seat && cards==&[candidate])
                    );
                    crate::game::engine::apply(
                        &mut state,
                        seat,
                        crate::types::actions::GameAction::SelectCards {
                            cards: pick.then_some(candidate).into_iter().collect(),
                        },
                    )
                    .unwrap();
                }
            }
            assert_eq!(state.tracked_object_sets[&prior], [old]);
            assert_eq!(
                state.tracked_object_sets[&fresh],
                candidate.filter(|_| pick).into_iter().collect::<Vec<_>>()
            );
        }
    }

    fn noop_continuation(
        state: &GameState,
        source: ObjectId,
        controller: PlayerId,
    ) -> PendingContinuation {
        PendingContinuation::new(
            Box::new(ResolvedAbility::new(
                Effect::NoOp,
                vec![],
                source,
                controller,
            )),
            state,
        )
    }

    /// The resolution-relevant slice of a state, compared before and after a
    /// refusal: the frames, the prompt, the carrier, and the tracked sets.
    fn resolution_slice(state: &GameState) -> serde_json::Value {
        serde_json::json!({
            "frames": serde_json::to_value(&*state.resolution_stack).unwrap(),
            "waiting_for": serde_json::to_value(&state.waiting_for).unwrap(),
            "carrier": serde_json::to_value(&state.resolving_stack_entry).unwrap(),
            "tracked": serde_json::to_value(&state.tracked_object_sets).unwrap(),
            "chain": serde_json::to_value(state.chain_tracked_set_id).unwrap(),
        })
    }

    fn three_player_with_relics(seed: u64) -> GameState {
        let mut state = GameState::new(FormatConfig::free_for_all(), 3, seed);
        state.turn_number = 1;
        for (card, owner) in [(1, 0), (2, 1), (3, 2)] {
            create_object(
                &mut state,
                CardId(seed * 10 + card),
                PlayerId(owner),
                format!("P{owner} Relic"),
                Zone::Battlefield,
            );
        }
        state
    }

    /// N1, empty pools: admission runs BEFORE the empty-pool exit. An
    /// inadmissible per-player choice — (a) inside an inline mana
    /// subresolution under another occurrence's carrier, or (b) with no carrier
    /// at all — whose every pool is empty must still be refused: no fresh
    /// tracked set, no `EffectResolved`, and an outer resolution's current set
    /// left bound. (c) An admitted choice with empty pools still publishes its
    /// empty result.
    ///
    /// REVERT PROBE: run admission after the empty-pool exit and (a) and (b)
    /// report completion and rebind the chain to a fresh empty set.
    #[test]
    fn an_inadmissible_choice_with_empty_pools_is_refused_before_any_publish() {
        fn creature_choice(source: ObjectId, controller: PlayerId) -> ResolvedAbility {
            let mut ability = per_opponent_battlefield_choice(source, controller);
            if let Effect::ChooseFromZone { filter, .. } = &mut ability.effect {
                *filter = Some(TargetFilter::Typed(TypedFilter::creature()));
            }
            ability
        }
        fn publishes_or_resolves(events: &[GameEvent]) -> bool {
            events.iter().any(|event| {
                matches!(
                    event,
                    GameEvent::EffectResolved {
                        kind: EffectKind::ChooseFromZone,
                        ..
                    }
                )
            })
        }

        // (a) Nested mana subresolution under P0's carrier; P0's current
        // chain set holds a legal P0 object.
        let mut state = three_player_with_relics(79);
        let p0_relic = state.battlefield.iter().copied().find(|id| {
            state
                .objects
                .get(id)
                .is_some_and(|o| o.controller == PlayerId(0))
        });
        let p0_relic = p0_relic.expect("P0 controls a relic");
        install_test_carrier(&mut state, ObjectId(790), PlayerId(0));
        super::super::publish_fresh_tracked_set(&mut state, vec![p0_relic]);
        let outer_set = state.chain_tracked_set_id;
        let before = resolution_slice(&state);
        state.mana_subresolution_depth = 1;
        let mut events = Vec::new();
        let refused = resolve(
            &mut state,
            &creature_choice(ObjectId(791), PlayerId(1)),
            &mut events,
        );
        state.mana_subresolution_depth = 0;
        assert!(
            matches!(&refused, Err(EffectError::InvalidParam(message)) if message.contains(PER_PLAYER_PARK_REFUSED)),
            "(a) refused explicitly: {refused:?}"
        );
        assert!(
            !publishes_or_resolves(&events),
            "(a) no EffectResolved: {events:?}"
        );
        assert_eq!(
            state.chain_tracked_set_id, outer_set,
            "(a) the outer set stays bound"
        );
        assert_eq!(resolution_slice(&state), before, "(a) nothing changed");

        // (b) No carrier at all.
        let mut state = three_player_with_relics(80);
        let before = resolution_slice(&state);
        let mut events = Vec::new();
        let refused = resolve(
            &mut state,
            &creature_choice(ObjectId(800), PlayerId(0)),
            &mut events,
        );
        assert!(
            matches!(&refused, Err(EffectError::InvalidParam(message)) if message.contains(PER_PLAYER_PARK_REFUSED)),
            "(b) refused explicitly: {refused:?}"
        );
        assert!(
            !publishes_or_resolves(&events),
            "(b) no EffectResolved: {events:?}"
        );
        assert_eq!(resolution_slice(&state), before, "(b) nothing changed");

        // (c) Positive: an admitted choice with empty pools publishes its
        // empty result and reports completion.
        let mut state = three_player_with_relics(81);
        install_test_carrier(&mut state, ObjectId(810), PlayerId(0));
        let mut events = Vec::new();
        resolve(
            &mut state,
            &creature_choice(ObjectId(810), PlayerId(0)),
            &mut events,
        )
        .expect("(c) the admitted choice resolves");
        assert!(
            publishes_or_resolves(&events),
            "(c) EffectResolved is emitted"
        );
        let bound = state
            .chain_tracked_set_id
            .expect("(c) a fresh set is bound");
        assert_eq!(state.tracked_object_sets.get(&bound), Some(&vec![]));
        assert!(
            state.active_per_player_zone_choice().is_none(),
            "(c) nothing parks"
        );
    }

    /// R7-A: a per-player iteration whose chooser is a (targeted) OPPONENT
    /// keeps its earlier, deferred behaviour when that opponent has left: no
    /// substitute election (which CR 800.4g would give to the still-present
    /// controller, not to the next player in turn order). Electing, latching
    /// and replacing an opponent chooser is a disclosed, unimplemented gap.
    ///
    /// REVERT PROBE: apply the dead-maker election to every chooser and this
    /// iteration raises a `SubstituteChooser` prompt.
    #[test]
    fn opponent_chooser_keeps_its_deferred_path_when_the_opponent_leaves() {
        let mut state = GameState::new(FormatConfig::free_for_all(), 4, 82);
        state.turn_number = 1;
        for (card, owner) in [(1, 1), (2, 2), (3, 3)] {
            create_object(
                &mut state,
                CardId(820 + card),
                PlayerId(owner),
                format!("P{owner} Relic"),
                Zone::Battlefield,
            );
        }
        install_test_carrier(&mut state, ObjectId(820), PlayerId(0));
        let mut ability = per_opponent_battlefield_choice(ObjectId(820), PlayerId(0));
        if let Effect::ChooseFromZone { chooser, .. } = &mut ability.effect {
            *chooser = Chooser::Opponent.into();
        }
        ability.targets = vec![TargetRef::Player(PlayerId(1))];
        crate::game::elimination::eliminate_player(
            &mut state,
            PlayerId(1),
            crate::types::events::LossReason::Conceded,
            &mut Vec::new(),
        );
        assert!(
            !players::is_alive(&state, PlayerId(1)) && players::is_alive(&state, PlayerId(0)),
            "reach: the targeted chooser left; the controller is still in the game"
        );

        resolve(&mut state, &ability, &mut Vec::new()).expect("the iteration parks");
        assert!(
            matches!(state.waiting_for, WaitingFor::ChooseFromZoneChoice { .. }),
            "the deferred path presents a pool, never an election: {:?}",
            state.waiting_for
        );
        let frame = state
            .active_per_player_zone_choice()
            .expect("reach: the iteration parked");
        assert_eq!(frame.nominee, None, "no substitute was elected");
        assert_eq!(
            frame.current,
            Some(PlayerId(2)),
            "the APNAP walk is unchanged"
        );
    }

    /// R7-A sibling: with an opponent chooser still in the game, the iteration
    /// keeps its earlier APNAP walk — no order prompt (CR 101.4c ordering is
    /// implemented only for the controller chooser).
    #[test]
    fn opponent_chooser_keeps_the_apnap_walk() {
        let mut state = GameState::new(FormatConfig::free_for_all(), 4, 83);
        state.turn_number = 1;
        for (card, owner) in [(1, 1), (2, 2), (3, 3)] {
            create_object(
                &mut state,
                CardId(830 + card),
                PlayerId(owner),
                format!("P{owner} Relic"),
                Zone::Battlefield,
            );
        }
        install_test_carrier(&mut state, ObjectId(830), PlayerId(0));
        let mut ability = per_opponent_battlefield_choice(ObjectId(830), PlayerId(0));
        if let Effect::ChooseFromZone { chooser, .. } = &mut ability.effect {
            *chooser = Chooser::Opponent.into();
        }
        ability.targets = vec![TargetRef::Player(PlayerId(1))];
        resolve(&mut state, &ability, &mut Vec::new()).expect("the iteration parks");
        match &state.waiting_for {
            WaitingFor::ChooseFromZoneChoice { player, .. } => {
                assert_eq!(*player, PlayerId(1), "the targeted opponent chooses")
            }
            other => panic!("expected the APNAP walk's first pool, got {other:?}"),
        }
        assert_eq!(
            state
                .active_per_player_zone_choice()
                .and_then(|frame| frame.current),
            Some(PlayerId(1))
        );
    }

    /// N1 (CR 605.3b + CR 605.4a): a per-player choice resolved inside an
    /// inline mana subresolution — nested under P0's paused carrier — is
    /// refused before it parks anything (mana abilities resolve immediately and
    /// cannot pause for a choice). P0's carrier and continuation are untouched.
    ///
    /// REVERT PROBE: skip `admit_per_player_park` and the nested choice parks a
    /// per-player frame and an order prompt inside the mana subresolution.
    #[test]
    fn per_player_choice_inside_a_mana_subresolution_is_refused() {
        let mut state = three_player_with_relics(71);
        let p0_source = ObjectId(700);
        let carrier = install_test_carrier(&mut state, p0_source, PlayerId(0));
        state.park_ability_continuation(noop_continuation(&state, p0_source, PlayerId(0)));
        let before = resolution_slice(&state);

        let nested = per_opponent_battlefield_choice(ObjectId(701), PlayerId(1));
        state.mana_subresolution_depth = 1;
        // The resolver refuses explicitly ...
        let error = resolve(&mut state, &nested, &mut Vec::new())
            .expect_err("a per-player choice inside a mana subresolution must be refused");
        assert!(
            matches!(&error, EffectError::InvalidParam(message) if message.contains(PER_PLAYER_PARK_REFUSED)),
            "refused explicitly: {error:?}"
        );
        // ... and through the production chain entry nothing parks.
        let _ = super::super::resolve_ability_chain(&mut state, &nested, &mut Vec::new(), 0);
        state.mana_subresolution_depth = 0;
        assert_eq!(
            resolution_slice(&state),
            before,
            "a refusal changes nothing"
        );
        assert_eq!(
            state.resolving_stack_entry.as_ref().map(|entry| entry.id),
            Some(carrier),
            "P0's carrier is untouched"
        );
        assert!(
            state.active_ability_continuation().is_some(),
            "P0's continuation is untouched"
        );
    }

    /// N1: with no carrier at all, a per-player choice is refused before it
    /// parks; with `repeat_for`, no repeat driver is left behind either.
    #[test]
    fn per_player_choice_without_a_carrier_is_refused_and_parks_nothing() {
        for repeat in [
            None,
            Some(crate::types::ability::QuantityExpr::Fixed { value: 2 }),
        ] {
            let mut state = three_player_with_relics(72);
            let before = resolution_slice(&state);
            let mut ability = per_opponent_battlefield_choice(ObjectId(720), PlayerId(0));
            ability.repeat_for = repeat.clone();
            let refused = resolve(&mut state, &ability, &mut Vec::new());
            assert!(
                matches!(&refused, Err(EffectError::InvalidParam(message)) if message.contains(PER_PLAYER_PARK_REFUSED)),
                "refused explicitly (repeat: {repeat:?}): {refused:?}"
            );
            let _ = super::super::resolve_ability_chain(&mut state, &ability, &mut Vec::new(), 0);
            assert!(
                state.resolution_stack.is_empty(),
                "no per-player frame and no repeat driver (repeat: {repeat:?})"
            );
            assert_eq!(resolution_slice(&state), before);
        }
    }

    /// N2 (CR 608.2): a second carrier cannot begin while one is installed —
    /// in release builds too — and `resolve_top` leaves the stack alone while a
    /// carrier's continuation is still parked.
    ///
    /// REVERT PROBE: let `begin_resolving_stack_entry` overwrite and the
    /// installed carrier is replaced.
    #[test]
    fn a_second_carrier_cannot_begin_while_one_is_installed() {
        let mut state = three_player_with_relics(73);
        let first = install_test_carrier(&mut state, ObjectId(730), PlayerId(0));
        state.park_ability_continuation(noop_continuation(&state, ObjectId(730), PlayerId(0)));

        let error = crate::game::stack::begin_resolving_stack_entry(
            &mut state,
            carrier_entry(ObjectId(91_731), ObjectId(731), PlayerId(1)),
            None,
        )
        .expect_err("a second begin is refused");
        assert_eq!(
            error,
            crate::game::stack::ResolutionCarrierError::AlreadyResolving
        );
        assert_eq!(
            state.resolving_stack_entry.as_ref().map(|entry| entry.id),
            Some(first),
            "the installed carrier is untouched"
        );

        crate::game::stack::push_to_stack(
            &mut state,
            carrier_entry(ObjectId(91_732), ObjectId(732), PlayerId(0)),
            &mut Vec::new(),
        );
        let stack_len = state.stack.len();
        crate::game::stack::resolve_top(&mut state, &mut Vec::new());
        assert_eq!(state.stack.len(), stack_len, "nothing was popped");
        assert_eq!(
            state.resolving_stack_entry.as_ref().map(|entry| entry.id),
            Some(first)
        );
    }

    /// R8. CR 731.3c + CR 608.2c: a chain-pool "choose from among" reader offers
    /// every object the chain set finds, the components of a merged member
    /// included; a membership-only set offers its members only.
    ///
    /// Nearest printed card: Necromantic Selection ("Destroy all creatures, then
    /// return a creature card put into a graveyard this way to the battlefield
    /// under your control. It's a black Zombie in addition to its other colors
    /// and types. Exile Necromantic Selection."). SYNTHETIC: for now
    /// that clause (and Starfall Invocation's, Zero Point Ballad's and Danse
    /// Macabre's) parses to `Effect::Unimplemented`, so no printed card reaches
    /// the chain-pool reader; the merge and the sacrifice are staged by hand.
    ///
    /// Before this change: the offer is `[host]` for both sources.
    /// Mutation: revert the `chain_tracked_set_cards` routing -> `[host]`.
    #[test]
    fn r8_chain_pool_offers_the_components_the_set_finds() {
        use crate::game::merge_tests::finding::{departed_merged, install_chain, sacrifice_effect};
        use crate::types::ability::ZoneChoiceCandidateSource;
        use crate::types::game_state::WaitingFor;

        let choose = |source| Effect::ChooseFromZone {
            count: 1,
            zone: Zone::Graveyard,
            additional_zones: Vec::new(),
            zone_owner: ZoneOwner::Controller,
            filter: None,
            chooser: Chooser::Controller.into(),
            candidate_source: source,
            reciprocal_role: None,
            gather_role: None,
            up_to: false,
            constraint: None,
            selection: crate::types::ability::CardSelectionMode::Chosen,
        };
        for source in [
            ZoneChoiceCandidateSource::Tracked,
            ZoneChoiceCandidateSource::Legacy,
        ] {
            for membership_only in [false, true] {
                let mut d = departed_merged(false);
                if membership_only {
                    d.state.tracked_set_member_origins.remove(&d.set);
                }
                let reader = install_chain(&mut d.state, vec![sacrifice_effect(), choose(source)]);
                let mut events = Vec::new();
                resolve(&mut d.state, &reader, &mut events).expect("the chooser resolves");
                let WaitingFor::ChooseFromZoneChoice { cards, .. } = &d.state.waiting_for else {
                    panic!(
                        "reach guard: the chooser offers a pick, got {:?}",
                        d.state.waiting_for
                    );
                };
                let expected = if membership_only {
                    vec![d.host]
                } else {
                    vec![d.host, d.rider]
                };
                assert_eq!(
                    cards, &expected,
                    "source {source:?}, membership_only {membership_only}"
                );
            }
        }
    }
}
