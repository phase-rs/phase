use crate::game::engine::EngineError;
use crate::game::players::{self, SubstituteChooserPreference};
use crate::game::visibility::private_view_audience;
use crate::game::zone_pipeline::{self, MoveActors, ZoneMoveRequest};
use crate::types::ability::{
    AbilityDefinition, DigRestSplitScope, Effect, EffectError, EffectKind, LibraryPosition,
    LibraryTopDisclosure, PileChooser, PileSeparator, PileSource, ResolvedAbility, TargetRef,
};
use crate::types::actions::GameAction;
use crate::types::events::{GameEvent, LibraryPileDisclosure, LibraryPileOperation};
use crate::types::game_state::{
    BatchCompletion, GameState, PileElectionPurpose, PileLook, PileResolutionContext, PileResult,
    PileSide, PrivateLibraryPiles, WaitingFor,
};
use crate::types::identifiers::{ObjectId, ObjectIncarnationRef};
use crate::types::player::PlayerId;
use crate::types::zones::Zone;
use std::collections::HashSet;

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
    let candidates = players::choosable_opponents(state, controller);
    // CR 608.2b: The stack's legality pass has already removed illegal target slots.
    let separator_player = match separator {
        PileSeparator::Controller => Some(controller),
        PileSeparator::ElectedOpponent => match candidates.as_slice() {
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
            players::substitute_chooser_election_for_controller(
                state,
                controller,
                SubstituteChooserPreference::PreserveOpponentRelation { original },
                players::player_exists_for_choice,
            )
            .candidates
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
    if purpose == PileElectionPurpose::Separator {
        frame.look = None;
    }
    state.waiting_for = WaitingFor::SeparatePilesChooseOpponent {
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
}

fn bind_separator(state: &mut GameState, player: PlayerId) {
    let frame = frame_mut(state);
    frame.substitute_for = None;
    // CR 701.20e: The look grant follows the separator and names the exact cards.
    frame.look = Some(PileLook {
        looker: player,
        cards: frame.cards.clone(),
    });
    state.waiting_for = WaitingFor::SeparatePilesPartition {
        player,
        eligible: frame.cards.iter().map(|card| card.object_id).collect(),
        remaining_subjects: Default::default(),
        completed: Default::default(),
        chooser: frame.context.controller,
        chosen_pile_effect: frame.chosen.clone(),
        unchosen_pile_effect: Some(frame.other.clone()),
        source_id: frame.context.source_id,
        pile_source: frame.source,
    };
}

fn bind_chooser(state: &mut GameState, player: PlayerId) {
    let frame = frame_mut(state);
    frame.substitute_for = None;
    state.waiting_for = WaitingFor::SeparatePilesChoice {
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
}

/// CR 701.20a: Publish these exact face-up occurrences without position or order.
pub(crate) fn public_pile_names<'a>(
    state: &GameState,
    cards: impl IntoIterator<Item = &'a ObjectIncarnationRef>,
) -> Vec<String> {
    let mut names: Vec<_> = cards
        .into_iter()
        .filter_map(|card| {
            state
                .objects
                .get(&card.object_id)
                .filter(|object| object.incarnation == card.incarnation)
                .map(|object| object.name.clone())
        })
        .collect();
    names.sort();
    names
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
    frame.partition = Some(PileResult {
        subject: player,
        pile_a: pile_a.iter().copied().collect(),
        pile_b: face_up.iter().map(|card| card.object_id).collect(),
    });
    frame.partition_audience = Some(partition_audience);
    frame.face_up = face_up;
    match frame.chooser {
        PileChooser::Controller => bind_chooser(state, controller),
        PileChooser::ElectedOpponent => {
            let candidates = players::choosable_opponents(state, controller);
            match candidates.as_slice() {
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
            state.waiting_for = WaitingFor::new_dig_rest_split(
                context.library_owner,
                context.library_owner,
                other,
                0,
                DigRestSplitScope::OrderOnly,
                Some(context.source_id),
                Some(Box::new(BatchCompletion::PrivateLibraryPiles)),
            );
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

pub(crate) fn finish(state: &mut GameState, events: &mut Vec<GameEvent>) {
    let Some(frame) = state.private_library_piles.take() else {
        return;
    };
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

/// CR 800.4a + CR 800.4g: The controller's departure empties the piles.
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
            if let WaitingFor::SeparatePilesChooseOpponent { candidates, .. } =
                &mut state.waiting_for
            {
                *candidates = live;
            }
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
    match election.candidates.as_slice() {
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
            offer_election(state, purpose, Some(original), election.candidates);
            DepartureSettlement::NotSettled
        }
    }
}
