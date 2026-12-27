use crate::game::engine::EngineError;
use crate::game::game_object::{GameObject, ObjectIncarnationRefExt};
use crate::game::players::{self, SubstituteChooserPreference};
use crate::game::turn_control;
use crate::game::visibility::private_view_audience;
use crate::game::zone_pipeline::{self, MoveActors, ZoneMoveRequest};
use crate::types::ability::{
    AbilityDefinition, DigRestSplitScope, Effect, EffectError, EffectKind, LibraryPosition,
    LibraryTopDisclosure, PileChooser, PileSeparator, PileSource, PlayerRelation, ResolvedAbility,
    TargetRef,
};
use crate::types::actions::GameAction;
use crate::types::card::LayoutKind;
use crate::types::events::{GameEvent, LibraryPileDisclosure, LibraryPileOperation};
use crate::types::game_state::{
    BatchCompletion, GameState, LibraryPlacementContinuation, PendingBatchDeliveries,
    PileElectionPurpose, PileLook, PileResolutionContext, PileResult, PileSide,
    PrivateLibraryPiles, StackEntryKind, WaitingFor,
};
use crate::types::identifiers::{ObjectId, ObjectIncarnationRef};
use crate::types::player::PlayerId;
use crate::types::zones::Zone;
use std::collections::{BTreeMap, HashSet};

pub(super) fn begin(
    state: &mut GameState,
    ability: &ResolvedAbility,
    count: u32,
    separator: &PileSeparator,
    chooser: PileChooser,
    chosen: &AbilityDefinition,
    other: &AbilityDefinition,
) -> Result<(), EffectError> {
    if !matches!(
        chosen.effect.as_ref(),
        Effect::ChangeZone {
            destination: Zone::Hand,
            ..
        }
    ) || !matches!(
        other.effect.as_ref(),
        Effect::ChangeZone {
            destination: Zone::Graveyard,
            ..
        } | Effect::PutAtLibraryPosition {
            position: LibraryPosition::Bottom,
            ..
        }
    ) {
        return Err(EffectError::InvalidParam(
            "unsupported private library pile disposition".into(),
        ));
    }
    let controller = ability.controller;
    let range_snap = crate::game::range::snapshot_for_source(state, ability.source_id);
    let candidates = if range_snap.is_none() {
        players::opponents_unlimited(state, controller)
            .into_iter()
            .filter(|&id| players::player_exists_for_choice(state, id))
            .collect()
    } else {
        players::choosable_opponents(state, controller)
    };
    // CR 608.2b: The stack's legality pass has already removed illegal target slots.
    let separator_player = match separator {
        PileSeparator::Controller => Some(controller),
        PileSeparator::ElectedOpponent => match candidates.as_slice() {
            // CR 801.5c (C8): no in-range separator under an active snapshot
            // — the fallback separates with no election prompt. `None` (no
            // living opponent at all) keeps the no-op.
            [] if range_snap.is_some() => {
                match players::closest_chooser_left(state, controller, PlayerRelation::Opponent) {
                    Some(fallback) => Some(fallback),
                    None => return Ok(()),
                }
            }
            [] => return Ok(()),
            [player] => Some(*player),
            _ => None,
        },
        PileSeparator::TargetOpponent { .. } => {
            let [TargetRef::Player(player), ..] = ability.targets.as_slice() else {
                return Ok(());
            };
            if !candidates.contains(player) {
                return Ok(());
            }
            Some(*player)
        }
    };
    if !players::is_alive(state, controller) {
        return Ok(());
    }
    let ids: Vec<_> = state
        .library_of(controller)
        .iter()
        .take(count as usize)
        .copied()
        .collect();
    if ids.is_empty() {
        return Ok(());
    }
    state.private_library_piles = Some(Box::new(PrivateLibraryPiles {
        context: PileResolutionContext {
            controller,
            library_owner: controller,
            source_id: ability.source_id,
        },
        reveal_anchor: state
            .resolving_stack_entry
            .as_ref()
            .map_or(ability.source_id, |entry| entry.id),
        cards: state.disclosed_occurrences(&ids),
        look: None,
        substitute_for: None,
        partition: None,
        partition_audience: None,
        partition_submitter: None,
        bound_chooser: None,
        face_up: Vec::new(),
        bottom_hand: None,
        chooser,
        source: PileSource::RevealedFromLibraryTop {
            count,
            disclosure: LibraryTopDisclosure::LookedAtBySeparator,
        },
        chosen: Box::new(chosen.clone()),
        other: Box::new(other.clone()),
    }));
    match separator_player {
        Some(player) => bind_separator(state, player),
        None => offer_election(state, PileElectionPurpose::Separator, None, candidates),
    }
    Ok(())
}

fn frame(state: &GameState) -> &PrivateLibraryPiles {
    state
        .private_library_piles
        .as_deref()
        .expect("private library pile prompt owns a frame")
}

fn frame_mut(state: &mut GameState) -> &mut PrivateLibraryPiles {
    state
        .private_library_piles
        .as_deref_mut()
        .expect("private library pile prompt owns a frame")
}

fn election_candidates(state: &GameState) -> Vec<PlayerId> {
    let frame = frame(state);
    let controller = frame.context.controller;
    match frame.substitute_for {
        Some(original) => {
            let election = players::substitute_chooser_election_for_controller(
                state,
                controller,
                SubstituteChooserPreference::PreserveOpponentRelation { original },
                players::player_exists_for_choice,
            );
            // CR 801.5a + CR 801.10 (C8): the substitute is chosen BY the
            // elector FOR the controller's piles — the 800.4g set narrows to
            // the elector's range AND the controller's range (call-site
            // filtering; the election shape itself is unchanged).
            election
                .candidates
                .into_iter()
                .filter(|&candidate| {
                    let range_snap =
                        crate::game::range::snapshot_for_source(state, frame.context.source_id);
                    crate::game::range::player_in_range_opt(range_snap, election.elector, candidate)
                        && crate::game::range::player_in_range_opt(
                            range_snap, controller, candidate,
                        )
                })
                .collect()
        }
        None => players::choosable_opponents(state, controller),
    }
}

fn offer_election(
    state: &mut GameState,
    purpose: PileElectionPurpose,
    substitute_for: Option<PlayerId>,
    candidates: Vec<PlayerId>,
) {
    let frame = frame_mut(state);
    frame.substitute_for = substitute_for;
    match purpose {
        PileElectionPurpose::Separator => frame.look = None,
        PileElectionPurpose::Chooser => frame.bound_chooser = None,
    }
    let prompt = WaitingFor::SeparatePilesChooseOpponent {
        purpose: Some(purpose),
        player: frame.context.controller,
        candidates,
        eligible: Default::default(),
        chooser: frame.context.controller,
        chosen_pile_effect: frame.chosen.clone(),
        unchosen_pile_effect: Some(frame.other.clone()),
        source_id: frame.context.source_id,
        pile_source: frame.source,
    };
    state.set_waiting_for(prompt);
}

fn chooser_role(frame: &PrivateLibraryPiles) -> crate::types::game_state::PileChooserRole {
    use crate::types::game_state::PileChooserRole;
    match frame.chooser {
        PileChooser::Controller => PileChooserRole::Seat(frame.context.controller),
        PileChooser::ElectedOpponent => PileChooserRole::Opponent,
    }
}

fn bind_separator(state: &mut GameState, player: PlayerId) {
    let frame = frame_mut(state);
    frame.substitute_for = None;
    // CR 701.20e: The look grant follows the separator and names the exact cards.
    frame.look = Some(PileLook {
        looker: player,
        cards: frame.cards.clone(),
    });
    let prompt = WaitingFor::SeparatePilesPartition {
        player,
        eligible: frame.cards.iter().map(|card| card.object_id).collect(),
        remaining_subjects: Default::default(),
        completed: Default::default(),
        chooser: chooser_role(frame),
        chosen_pile_effect: frame.chosen.clone(),
        unchosen_pile_effect: Some(frame.other.clone()),
        source_id: frame.context.source_id,
        pile_source: frame.source,
    };
    state.set_waiting_for(prompt);
}

fn bind_chooser(state: &mut GameState, player: PlayerId) {
    let frame = frame_mut(state);
    frame.substitute_for = None;
    frame.bound_chooser = Some(player);
    let prompt = WaitingFor::SeparatePilesChoice {
        player,
        pending: Default::default(),
        current: frame
            .partition
            .clone()
            .expect("pile chooser follows submission"),
        chosen_pile_effect: frame.chosen.clone(),
        unchosen_pile_effect: Some(frame.other.clone()),
        source_id: frame.context.source_id,
        pile_source: frame.source,
    };
    state.set_waiting_for(prompt);
}

fn public_pile_identity(object: &GameObject) -> (String, Option<&str>) {
    // CR 712.1 + CR 713.1 + CR 712.4 + CR 713.3: A revealed double-faced or meld card can be
    // inspected on both sides, including the oversized face of a meld pair.
    match object.back_face.as_ref() {
        Some(back)
            if matches!(
                back.layout_kind,
                Some(LayoutKind::Transform | LayoutKind::Modal | LayoutKind::Meld)
            ) =>
        {
            (
                format!("{} // {}", object.name, back.name),
                (back.layout_kind == Some(LayoutKind::Meld)).then_some(back.name.as_str()),
            )
        }
        _ => (object.name.clone(), None),
    }
}

fn public_pile_objects<'a>(
    state: &'a GameState,
    cards: impl IntoIterator<Item = &'a ObjectIncarnationRef> + 'a,
) -> impl Iterator<Item = &'a GameObject> + 'a {
    cards.into_iter().filter_map(|card| {
        let object = state.objects.get(&card.object_id)?;
        (object.incarnation == card.incarnation).then_some(object)
    })
}

/// CR 701.20a: Publish these exact face-up occurrences without position or order.
pub(crate) fn public_pile_names<'a>(
    state: &'a GameState,
    cards: impl IntoIterator<Item = &'a ObjectIncarnationRef> + 'a,
) -> Vec<String> {
    let mut names: Vec<_> = public_pile_objects(state, cards)
        .map(|object| public_pile_identity(object).0)
        .collect();
    names.sort_unstable();
    names
}

pub(crate) fn public_pile_back_catalog_names(state: &GameState) -> BTreeMap<String, String> {
    let cards = state
        .unindexed_library_pile_reveals
        .values()
        .chain(
            state
                .private_library_piles
                .iter()
                .map(|frame| &frame.face_up),
        )
        .flatten();
    public_pile_objects(state, cards)
        .filter_map(|object| {
            let (identity, back_catalog_name) = public_pile_identity(object);
            Some((identity, back_catalog_name?.to_owned()))
        })
        .collect()
}

fn partition_disclosure(
    state: &GameState,
    player: PlayerId,
    pile_a: &[ObjectId],
    face_up_names: Vec<String>,
) -> LibraryPileDisclosure {
    LibraryPileDisclosure {
        operation: LibraryPileOperation::Partition,
        player,
        face_up_names,
        private_cards: pile_a.to_vec(),
        audience: private_view_audience(state, player),
    }
}

fn bottom_order_disclosure(state: &GameState, order: &[ObjectId]) -> LibraryPileDisclosure {
    let frame = frame(state);
    let player = frame.context.library_owner;
    LibraryPileDisclosure {
        operation: LibraryPileOperation::BottomOrder,
        player,
        face_up_names: public_pile_names(
            state,
            frame
                .face_up
                .iter()
                .filter(|card| order.contains(&card.object_id)),
        ),
        private_cards: order.to_vec(),
        audience: private_view_audience(state, player),
    }
}

/// CR 404.3: The prospective graveyard order is private until delivery.
pub(crate) fn graveyard_order_disclosure(
    state: &GameState,
    player: PlayerId,
    cards: &[ObjectId],
) -> LibraryPileDisclosure {
    LibraryPileDisclosure {
        operation: LibraryPileOperation::GraveyardOrder,
        player,
        face_up_names: Vec::new(),
        private_cards: cards.to_vec(),
        audience: private_view_audience(state, player),
    }
}

pub(crate) fn submitted_disclosure(
    state: &GameState,
    action: &GameAction,
) -> Option<LibraryPileDisclosure> {
    let frame = state.private_library_piles.as_ref()?;
    match (&state.waiting_for, action) {
        (WaitingFor::SeparatePilesPartition { .. }, GameAction::SubmitPilePartition { pile_a }) => {
            let names = public_pile_names(
                state,
                frame
                    .cards
                    .iter()
                    .filter(|card| !pile_a.contains(&card.object_id)),
            );
            Some(partition_disclosure(
                state,
                frame.look.as_ref()?.looker,
                pile_a,
                names,
            ))
        }
        (WaitingFor::DigRestSplitChoice { .. }, GameAction::SelectCards { cards })
            if frame.bottom_hand.is_some() =>
        {
            Some(bottom_order_disclosure(state, cards))
        }
        (WaitingFor::DigRestSplitChoice { .. }, GameAction::SelectCards { cards }) => {
            let arrangement = zone_pipeline::offered_graveyard_arrangement(state)?;
            Some(graveyard_order_disclosure(state, arrangement.owner, cards))
        }
        _ => None,
    }
}

fn partition(
    state: &mut GameState,
    player: PlayerId,
    pile_a: &[ObjectId],
    events: &mut Vec<GameEvent>,
) -> Result<(), EngineError> {
    let frame = frame(state);
    let eligible: HashSet<_> = frame.cards.iter().map(|card| card.object_id).collect();
    let submitted: HashSet<_> = pile_a.iter().copied().collect();
    // CR 700.3a + CR 700.3d: An exhaustive partition may include an empty side.
    if submitted.len() != pile_a.len() || !submitted.is_subset(&eligible) {
        return Err(EngineError::InvalidAction(
            "invalid library pile partition".into(),
        ));
    }
    let mut face_up: Vec<_> = frame
        .cards
        .iter()
        .copied()
        .filter(|card| !submitted.contains(&card.object_id))
        .collect();
    // CR 701.20a: Publish face-up identities without their library order.
    face_up.sort_by_key(|card| card.object_id);
    let names = public_pile_names(state, &face_up);
    let disclosure = partition_disclosure(state, player, pile_a, names.clone());
    let partition_audience = disclosure.audience.clone();
    let partition_submitter = turn_control::authorized_submitter_for_player(state, player);
    events.push(GameEvent::LibraryPileDisclosed(Box::new(disclosure)));
    if !face_up.is_empty() {
        // Keep this publication unindexed. Occurrences would also be recorded
        // in the generic public reveal set at the event boundary.
        events.push(GameEvent::CardsRevealed {
            player,
            card_ids: Vec::new(),
            card_names: names,
            occurrences: Vec::new(),
        });
    }
    let frame = frame_mut(state);
    let controller = frame.context.controller;
    let source_id = frame.context.source_id;
    frame.partition = Some(PileResult {
        subject: player,
        pile_a: pile_a.iter().copied().collect(),
        pile_b: face_up.iter().map(|card| card.object_id).collect(),
    });
    frame.partition_audience = Some(partition_audience);
    frame.partition_submitter = Some(partition_submitter);
    frame.face_up = face_up;
    match frame.chooser {
        PileChooser::Controller => bind_chooser(state, controller),
        PileChooser::ElectedOpponent => {
            let range_snap = crate::game::range::snapshot_for_source(state, source_id);
            let candidates = if range_snap.is_none() {
                players::opponents_unlimited(state, controller)
                    .into_iter()
                    .filter(|&id| players::player_exists_for_choice(state, id))
                    .collect()
            } else {
                players::choosable_opponents(state, controller)
            };
            match candidates.as_slice() {
                // CR 801.5c (C8): same fallback as the separator election —
                // the fallback chooses the pile with no prompt; `None`
                // finishes as before.
                [] if range_snap.is_some() => {
                    match players::closest_chooser_left(state, controller, PlayerRelation::Opponent)
                    {
                        Some(fallback) => bind_chooser(state, fallback),
                        None => finish(state, events),
                    }
                }
                [] => {
                    finish(state, events);
                }
                [player] => bind_chooser(state, *player),
                _ => offer_election(state, PileElectionPurpose::Chooser, None, candidates),
            }
        }
    }
    Ok(())
}

fn choose_pile(state: &mut GameState, side: PileSide, events: &mut Vec<GameEvent>) {
    let frame = frame(state);
    let partition = frame
        .partition
        .as_ref()
        .expect("pile chooser follows submission");
    let (hand, other) = match side {
        PileSide::A => (&partition.pile_a, &partition.pile_b),
        PileSide::B => (&partition.pile_b, &partition.pile_a),
    };
    let hand = hand.clone();
    let other: Vec<_> = other.iter().copied().collect();
    if matches!(
        frame.other.effect.as_ref(),
        Effect::PutAtLibraryPosition {
            position: LibraryPosition::Bottom,
            ..
        }
    ) {
        let context = frame.context;
        if other.len() > 1 {
            frame_mut(state).bottom_hand = Some(hand);
            state.set_waiting_for(WaitingFor::new_dig_rest_split(
                context.library_owner,
                context.library_owner,
                other,
                0,
                DigRestSplitScope::OrderOnly,
                Some(context.source_id),
                Some(Box::new(BatchCompletion::PrivateLibraryPiles)),
            ));
        } else {
            deliver(state, &hand, &other, Zone::Library, events);
        }
    } else {
        deliver(state, &hand, &other, Zone::Graveyard, events);
    }
}

fn deliver(
    state: &mut GameState,
    hand: &im::Vector<ObjectId>,
    other: &[ObjectId],
    destination: Zone,
    events: &mut Vec<GameEvent>,
) {
    let context = frame(state).context;
    let mut other_members = other.to_vec();
    if destination == Zone::Library {
        // CR 401.4: Only the reorder operation receives the submitted ranks.
        other_members.sort_unstable();
    }
    let actors = MoveActors::performer_and_owner(context.controller);
    let requests = hand
        .iter()
        .map(|&id| ZoneMoveRequest::effect(id, Zone::Hand, context.source_id).actors(actors))
        .chain(other_members.into_iter().map(|id| {
            let mut request =
                ZoneMoveRequest::effect(id, destination, context.source_id).actors(actors);
            if destination == Zone::Library {
                request.placement = Some(LibraryPosition::Bottom);
            }
            request
        }))
        .collect();
    zone_pipeline::deliver_library_pile_disposition(
        state,
        requests,
        (destination == Zone::Library).then_some((context.library_owner, other)),
        events,
    );
}

pub(crate) fn handle_choice(
    state: &mut GameState,
    waiting: &WaitingFor,
    action: &GameAction,
    events: &mut Vec<GameEvent>,
) -> Result<bool, EngineError> {
    if state.private_library_piles.is_none() {
        return Ok(false);
    }
    match (waiting, action) {
        (
            WaitingFor::SeparatePilesChooseOpponent {
                purpose: Some(purpose),
                ..
            },
            GameAction::ChoosePileOpponent { opponent },
        ) => {
            if !election_candidates(state).contains(opponent) {
                return Err(EngineError::InvalidAction(
                    "ineligible pile election candidate".into(),
                ));
            }
            match purpose {
                PileElectionPurpose::Separator => bind_separator(state, *opponent),
                PileElectionPurpose::Chooser => bind_chooser(state, *opponent),
            }
        }
        (
            WaitingFor::SeparatePilesPartition { player, .. },
            GameAction::SubmitPilePartition { pile_a },
        ) => partition(state, *player, pile_a, events)?,
        (WaitingFor::SeparatePilesChoice { .. }, GameAction::ChoosePile { pile }) => {
            choose_pile(state, *pile, events)
        }
        (
            WaitingFor::DigRestSplitChoice { cards, .. },
            GameAction::SelectCards { cards: order },
        ) => {
            let Some(hand) = frame(state).bottom_hand.clone() else {
                return Ok(false);
            };
            if order.len() != cards.len()
                || order.iter().collect::<HashSet<_>>() != cards.iter().collect()
            {
                return Err(EngineError::InvalidAction(
                    "bottom order must be a permutation of the pile".into(),
                ));
            }
            events.push(GameEvent::LibraryPileDisclosed(Box::new(
                bottom_order_disclosure(state, order),
            )));
            frame_mut(state).bottom_hand = None;
            deliver(state, &hand, order, Zone::Library, events);
        }
        _ => return Ok(false),
    }
    Ok(true)
}

fn same_members<T: Copy + Eq + std::hash::Hash>(
    left: impl IntoIterator<Item = T>,
    right: impl IntoIterator<Item = T>,
) -> bool {
    fn unique<T: Eq + std::hash::Hash>(items: impl IntoIterator<Item = T>) -> Option<HashSet<T>> {
        let mut set = HashSet::new();
        for item in items {
            if !set.insert(item) {
                return None;
            }
        }
        Some(set)
    }
    unique(left).is_some_and(|left| unique(right) == Some(left))
}

fn is_private_source(source: PileSource) -> bool {
    matches!(
        source,
        PileSource::RevealedFromLibraryTop {
            disclosure: LibraryTopDisclosure::LookedAtBySeparator,
            ..
        }
    )
}

fn batch_matches_partition(
    owner: &PendingBatchDeliveries,
    frame: &PrivateLibraryPiles,
    partition: &PileResult,
) -> bool {
    if !same_members(
        owner
            .logical_zone_change_group
            .announced_members()
            .iter()
            .copied(),
        frame.cards.iter().copied(),
    ) {
        return false;
    }
    let bottom = matches!(
        frame.other.effect.as_ref(),
        Effect::PutAtLibraryPosition {
            position: LibraryPosition::Bottom,
            ..
        }
    );
    let other_zone = if bottom {
        Zone::Library
    } else {
        Zone::Graveyard
    };
    let Some(staged) = owner.staged.as_ref() else {
        return false;
    };
    if !same_members(
        staged.members.iter().map(|member| member.identity),
        frame.cards.iter().copied(),
    ) {
        return false;
    }
    let destinations_match = |hand: &im::Vector<ObjectId>, other: &im::Vector<ObjectId>| {
        same_members(
            staged
                .members
                .iter()
                .filter(|member| member.request.destination == Zone::Hand)
                .map(|member| member.identity.object_id),
            hand.iter().copied(),
        ) && same_members(
            staged
                .members
                .iter()
                .filter(|member| member.request.destination == other_zone)
                .map(|member| member.identity.object_id),
            other.iter().copied(),
        ) && match &owner.library_reorder {
            Some(reorder) if bottom => {
                reorder
                    .bottom_placement
                    .as_ref()
                    .is_some_and(|(player, order)| {
                        *player == frame.context.library_owner
                            && same_members(
                                order.iter().copied(),
                                frame
                                    .cards
                                    .iter()
                                    .copied()
                                    .filter(|card| other.contains(&card.object_id)),
                            )
                    })
            }
            None => !bottom,
            Some(_) => false,
        }
    };
    destinations_match(&partition.pile_a, &partition.pile_b)
        || destinations_match(&partition.pile_b, &partition.pile_a)
}

/// Validate the prompt or parked delivery against its private pile authority.
pub(crate) fn validate_restored_authority(state: &GameState) -> Result<(), String> {
    use crate::types::resolution::ResolutionFrame;

    let waiting = &state.waiting_for;
    let private_prompt = match waiting {
        WaitingFor::SeparatePilesChooseOpponent {
            pile_source,
            purpose,
            ..
        } => is_private_source(*pile_source) || purpose.is_some(),
        WaitingFor::SeparatePilesPartition { pile_source, .. }
        | WaitingFor::SeparatePilesChoice { pile_source, .. } => is_private_source(*pile_source),
        WaitingFor::DigRestSplitChoice {
            completion: Some(LibraryPlacementContinuation::Requests(completion)),
            ..
        } => matches!(completion.as_ref(), BatchCompletion::PrivateLibraryPiles),
        _ => false,
    };
    let mut owners = state
        .resolution_stack
        .iter()
        .filter_map(|entry| match entry {
            ResolutionFrame::BatchDelivery(owner)
                if matches!(owner.completion, Some(BatchCompletion::PrivateLibraryPiles)) =>
            {
                Some(owner.as_ref())
            }
            _ => None,
        });
    let owner = owners.next();
    let invalid = || "inconsistent private library pile resolution authority".to_string();
    let Some(frame) = &state.private_library_piles else {
        return if private_prompt || owner.is_some() {
            Err(invalid())
        } else {
            Ok(())
        };
    };
    if owners.next().is_some() || private_prompt == owner.is_some() {
        return Err(invalid());
    }
    let controller = frame.context.controller;
    let library_owner = frame.context.library_owner;
    let source = frame.context.source_id;
    let seat_exists = |seat| state.players.iter().any(|player| player.id == seat);
    let card_ids = || frame.cards.iter().map(|card| card.object_id);
    let PileSource::RevealedFromLibraryTop {
        count,
        disclosure: LibraryTopDisclosure::LookedAtBySeparator,
    } = frame.source
    else {
        return Err(invalid());
    };
    if !seat_exists(library_owner)
        || frame.cards.len() > count as usize
        // CR 700.3c: Before delivery, the original top cards are still in place.
        || (owner.is_none()
            && !state.library_of(library_owner).iter().take(count as usize).map(|id| {
                state.objects.get(id).filter(|object| object.zone == Zone::Library)
                    .map(ObjectIncarnationRef::from_object)
            }).eq(frame.cards.iter().copied().map(Some)))
        || controller != library_owner
        || !seat_exists(controller)
        || frame.cards.is_empty()
        // `same_members` also rejects duplicates, so this checks the cards are distinct.
        || !same_members(card_ids(), card_ids())
        || frame
            .look
            .as_ref()
            .is_some_and(|look| !seat_exists(look.looker) || look.cards != frame.cards)
        || frame.bound_chooser.is_some_and(|player| {
            !seat_exists(player)
                || (frame.chooser == PileChooser::Controller && player != controller)
        })
    {
        return Err(invalid());
    }

    if let Some(partition) = &frame.partition {
        let Some(looker) = frame.look.as_ref().map(|look| look.looker) else {
            return Err(invalid());
        };
        let Some(submitter) = frame.partition_submitter else {
            return Err(invalid());
        };
        let audience = turn_control::decision_audience_for_controller(looker, submitter);
        if partition.subject != looker
            || !seat_exists(submitter)
            || frame.partition_audience.as_ref() != Some(&audience)
            || !same_members(
                partition.pile_a.iter().chain(&partition.pile_b).copied(),
                card_ids(),
            )
            || !same_members(
                frame.face_up.iter().copied(),
                frame.cards.iter().copied().filter(|card| {
                    partition.pile_b.contains(&card.object_id)
                        && (frame.face_up.contains(card)
                            || state.objects.get(&card.object_id).is_some_and(|object| {
                                object.zone == Zone::Library
                                    && object.incarnation == card.incarnation
                            }))
                }),
            )
        {
            return Err(invalid());
        }
    } else if !frame.face_up.is_empty()
        || frame.partition_audience.is_some()
        || frame.partition_submitter.is_some()
        || frame.bound_chooser.is_some()
        || frame.bottom_hand.is_some()
    {
        return Err(invalid());
    }

    if let Some(owner) = owner {
        if owner.staged.as_ref().is_some_and(|staged| {
            staged.stage == crate::types::game_state::BatchDeliveryStage::Arranging
        }) && zone_pipeline::staged_arrangement_prompt(owner).as_ref() != Some(waiting)
        {
            return Err(invalid());
        }
        return if frame.bottom_hand.is_none()
            && frame.substitute_for.is_none()
            && frame.bound_chooser.is_some()
            && frame
                .partition
                .as_ref()
                .is_some_and(|partition| batch_matches_partition(owner, frame, partition))
        {
            Ok(())
        } else {
            Err(invalid())
        };
    }

    // Prompt data doubles as a projection of the execution owner. Reconcile
    // both before either the action dispatcher or visibility can consume it.
    let payload_matches =
        |pile_source, source_id, chosen: &AbilityDefinition, other: Option<&AbilityDefinition>| {
            pile_source == frame.source
                && source_id == source
                && chosen == frame.chosen.as_ref()
                && other == Some(frame.other.as_ref())
        };
    let valid = match waiting {
        WaitingFor::SeparatePilesChooseOpponent {
            player,
            purpose: Some(purpose),
            candidates,
            eligible,
            chooser,
            chosen_pile_effect,
            unchosen_pile_effect,
            source_id,
            pile_source,
        } => {
            *player == controller
                && *chooser == controller
                && eligible.is_empty()
                && payload_matches(
                    *pile_source,
                    *source_id,
                    chosen_pile_effect,
                    unchosen_pile_effect.as_deref(),
                )
                && candidates == &election_candidates(state)
                && frame.bound_chooser.is_none()
                && frame.bottom_hand.is_none()
                && match purpose {
                    PileElectionPurpose::Separator => {
                        frame.partition.is_none() && frame.look.is_none()
                    }
                    PileElectionPurpose::Chooser => {
                        frame.partition.is_some() && frame.chooser == PileChooser::ElectedOpponent
                    }
                }
        }
        WaitingFor::SeparatePilesPartition {
            player,
            eligible,
            remaining_subjects,
            completed,
            chooser,
            chosen_pile_effect,
            unchosen_pile_effect,
            source_id,
            pile_source,
        } => {
            frame.partition.is_none()
                && frame.substitute_for.is_none()
                && frame
                    .look
                    .as_ref()
                    .is_some_and(|look| look.looker == *player)
                && *chooser == chooser_role(frame)
                && remaining_subjects.is_empty()
                && completed.is_empty()
                && eligible.iter().copied().eq(card_ids())
                && payload_matches(
                    *pile_source,
                    *source_id,
                    chosen_pile_effect,
                    unchosen_pile_effect.as_deref(),
                )
        }
        WaitingFor::SeparatePilesChoice {
            player,
            pending,
            current,
            chosen_pile_effect,
            unchosen_pile_effect,
            source_id,
            pile_source,
        } => {
            frame.bound_chooser == Some(*player)
                && frame.substitute_for.is_none()
                && frame.bottom_hand.is_none()
                && pending.is_empty()
                && frame.partition.as_ref() == Some(current)
                && payload_matches(
                    *pile_source,
                    *source_id,
                    chosen_pile_effect,
                    unchosen_pile_effect.as_deref(),
                )
        }
        WaitingFor::DigRestSplitChoice {
            player,
            library_owner: prompt_owner,
            cards,
            top_count,
            bottom_count,
            scope,
            source_id,
            ..
        } => {
            *player == library_owner
                && *prompt_owner == library_owner
                && *source_id == Some(source)
                && *scope == DigRestSplitScope::OrderOnly
                && *top_count == 0
                && *bottom_count == cards.len()
                && cards.len() > 1
                && frame.bound_chooser.is_some()
                && frame.substitute_for.is_none()
                && matches!(
                    frame.other.effect.as_ref(),
                    Effect::PutAtLibraryPosition {
                        position: LibraryPosition::Bottom,
                        ..
                    }
                )
                && frame
                    .partition
                    .as_ref()
                    .zip(frame.bottom_hand.as_ref())
                    .is_some_and(|(partition, hand)| {
                        let matches_sides =
                            |chosen: &im::Vector<ObjectId>, other: &im::Vector<ObjectId>| {
                                hand == chosen
                                    && same_members(cards.iter().copied(), other.iter().copied())
                            };
                        matches_sides(&partition.pile_a, &partition.pile_b)
                            || matches_sides(&partition.pile_b, &partition.pile_a)
                    })
        }
        _ => false,
    };
    if valid {
        Ok(())
    } else {
        Err(invalid())
    }
}

pub(crate) fn finish(state: &mut GameState, events: &mut Vec<GameEvent>) {
    let frame = state
        .private_library_piles
        .take()
        .expect("private library pile completion owns a frame");
    // CR 109.5 + CR 800.4a: the departed library owner's cards leave with
    // them. If the spell survives, its live controller receives the rider.
    if !players::is_alive(state, frame.context.library_owner) {
        let source = frame.context.source_id;
        super::super::rebind_parked_ability_to_live_controller(state, |state| {
            let entry = state.resolving_stack_entry.as_ref()?;
            if entry.id != source || !matches!(entry.kind, StackEntryKind::Spell { .. }) {
                return None;
            }
            let chain = state
                .active_ability_continuation_frame_mut()?
                .pending
                .chain
                .as_mut();
            (chain.source_id == source).then_some(chain)
        });
    }
    let still_in_library = frame.face_up.into_iter().filter(|identity| {
        state
            .objects
            .get(&identity.object_id)
            .is_some_and(|object| {
                object.zone == Zone::Library && object.incarnation == identity.incarnation
            })
    });
    let mut survivors = still_in_library.peekable();
    if survivors.peek().is_some() {
        let published = state
            .unindexed_library_pile_reveals
            .entry(frame.reveal_anchor)
            .or_default();
        for card in survivors {
            if !published.contains(&card) {
                published.push(card);
            }
        }
        published.sort_by_key(|card| card.object_id);
    }
    events.push(GameEvent::EffectResolved {
        kind: EffectKind::SeparateIntoPiles,
        source_id: frame.context.source_id,
        subject: None,
    });
    let active = state.active_player;
    let priority = if players::is_alive(state, active) {
        active
    } else {
        players::next_player_in_turn_order(state, active)
    };
    crate::game::engine_resolution_choices::finish_with_continuation(state, priority, events);
}

/// CR 800.4a + CR 800.4g: The library owner's cards leave with that player.
/// A surviving spell can finish its remaining instructions under its live controller.
/// Only a role already assigned to a specific player is eligible for substitution.
pub(crate) fn reconcile_departure(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
) -> crate::game::engine_resolution_choices::DepartureSettlement {
    use crate::game::engine_resolution_choices::DepartureSettlement;
    let Some(frame) = state.private_library_piles.as_ref() else {
        return DepartureSettlement::NotSettled;
    };
    let controller = frame.context.controller;
    match &state.waiting_for {
        WaitingFor::SeparatePilesChooseOpponent { .. }
        | WaitingFor::SeparatePilesPartition { .. }
        | WaitingFor::SeparatePilesChoice { .. } => {}
        WaitingFor::DigRestSplitChoice { .. } if frame.bottom_hand.is_some() => {}
        // A staged disposition reconciles its own members and calls the same completion.
        _ => return DepartureSettlement::NotSettled,
    }
    if !players::is_alive(state, controller) {
        finish(state, events);
        return DepartureSettlement::Settled;
    }
    let (purpose, original) = match state.waiting_for {
        WaitingFor::SeparatePilesChooseOpponent { .. } => {
            let live = election_candidates(state);
            if live.is_empty() {
                finish(state, events);
                return DepartureSettlement::Settled;
            }
            state.edit_waiting_for(|prompt| {
                if let WaitingFor::SeparatePilesChooseOpponent { candidates, .. } = prompt {
                    *candidates = live;
                }
            });
            return DepartureSettlement::NotSettled;
        }
        WaitingFor::SeparatePilesPartition { player, .. } if !players::is_alive(state, player) => {
            (PileElectionPurpose::Separator, player)
        }
        WaitingFor::SeparatePilesChoice { player, .. } if !players::is_alive(state, player) => {
            (PileElectionPurpose::Chooser, player)
        }
        _ => return DepartureSettlement::NotSettled,
    };
    let election = players::substitute_chooser_election_for_controller(
        state,
        controller,
        SubstituteChooserPreference::PreserveOpponentRelation { original },
        players::player_exists_for_choice,
    );
    // CR 801.5a + CR 801.10 (C8): same elector ∩ controller narrowing as
    // `election_candidates` — the departure settle mints from the same
    // authority, so it narrows identically.
    let source_id = frame.context.source_id;
    let candidates: Vec<PlayerId> = election
        .candidates
        .into_iter()
        .filter(|&candidate| {
            let range_snap = crate::game::range::snapshot_for_source(state, source_id);
            crate::game::range::player_in_range_opt(range_snap, election.elector, candidate)
                && crate::game::range::player_in_range_opt(range_snap, controller, candidate)
        })
        .collect();
    match candidates.as_slice() {
        [] => {
            finish(state, events);
            DepartureSettlement::Settled
        }
        [player] => {
            match purpose {
                PileElectionPurpose::Separator => bind_separator(state, *player),
                PileElectionPurpose::Chooser => bind_chooser(state, *player),
            }
            DepartureSettlement::NotSettled
        }
        _ => {
            offer_election(state, purpose, Some(original), candidates);
            DepartureSettlement::NotSettled
        }
    }
}
