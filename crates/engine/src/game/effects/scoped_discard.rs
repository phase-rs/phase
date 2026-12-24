//! CR 101.4: per-player hand discards for one simultaneous instruction
//! ("each opponent discards a card", "each player discards a card").
//!
//! Every affected player chooses in APNAP order while every hand is intact, and
//! only then do the chosen cards leave their hands together. The picks are held
//! in the shared `PendingPlayerScopeChoice` carrier until the last choice is
//! made. CR 101.4a lets hands stay face down: a later chooser never learns
//! which card an earlier one picked, and the carrier is never projected to a
//! viewer with its picks (`visibility`).
//!
//! The pool, count and "up to" rules are the ones `discard::resolve` applies to
//! one seat (`discard::player_hand_discard_pool` is their single authority).
//! Optional discards stage replacement decisions for the whole cohort before
//! moving any of its cards (CR 101.4 + CR 614.6).

use crate::game::game_object::ObjectIncarnationRefExt;
use crate::types::ability::{
    Effect, EffectError, EffectKind, ResolvedAbility, TargetFilter, TargetRef,
};
use crate::types::events::GameEvent;
use crate::types::game_state::{DiscardCause, GameState, PendingPlayerScopeChoice, WaitingFor};
use crate::types::identifiers::{ObjectId, ObjectIncarnationRef};
use crate::types::player::PlayerId;
use crate::types::zones::Zone;

use super::discard::{
    discard_count, discard_floor, player_hand_discard_pool, PlayerHandDiscardPool,
};

/// CR 101.4: whether this player fan-out is a bare, chosen hand discard
/// whose per-player choices must all be made before any card is discarded.
///
/// Only the bare instruction is collected. A random discard makes no choice
/// (CR 701.9b); an "unless" discard (CR 608.2c) and any per-player rider — an
/// unless-cost, a repeat, a condition or its
/// "otherwise" branch, a published result — keep the generic per-seat route,
/// which owns those prompts. "May discard a card" has the same legal picks
/// as "discard up to one card" and collects the decision in the card prompt.
pub(super) fn should_collect_player_scope_choices(ability: &ResolvedAbility) -> bool {
    matches!(
        &ability.effect,
        Effect::Discard {
            target,
            selection,
            count,
            unless_filter: None,
            ..
        } if selection.is_chosen()
            && (!ability.optional || (ability.multi_target.is_none()
                && matches!(count, crate::types::ability::QuantityExpr::Fixed { value: 1 })))
            && (matches!(target, TargetFilter::Controller | TargetFilter::ScopedPlayer)
                || (ability.multi_target.is_some() && super::is_multi_target_player_filter(target)))
    ) && ability.sub_ability.is_none()
        && ability.else_ability.is_none()
        && ability.unless_pay.is_none()
        && ability.optional_for.is_none()
        && ability.optional_player.is_none()
        && ability.condition.is_none()
        && ability.repeat_for.is_none()
        && ability.repeat_until.is_none()
        && ability.declares_return_result.is_none()
        && ability.targets.is_empty()
}

enum ScopedDiscardStep {
    /// CR 608.2d: nothing to choose (an empty pool, a zero count, no player).
    Noop,
    /// The whole eligible pool is discarded; there is no choice to make.
    Forced(Vec<ObjectId>),
    Prompt {
        player: PlayerId,
        count: usize,
        up_to: bool,
        /// The fewest cards the seat must choose when `up_to`: 0 for "any number" (CR 107.1c), 1 for "one or more" (card text).
        min_count: usize,
        cards: Vec<ObjectId>,
    },
}

/// What a collected answer led to.
pub(crate) enum PendingPlayerScopeDiscardOutcome {
    WaitingForNextChoice,
    /// A CR 616.1 replacement choice parked the delivery; the replacement-choice
    /// resume path finishes it and then drains the continuation.
    PausedForReplacement,
    Completed {
        events_before: usize,
        events_after: usize,
    },
}

/// The single authority on what `seat` chooses from now (CR 701.9b).
fn scoped_discard_step(
    state: &GameState,
    template: &ResolvedAbility,
    original_controller: PlayerId,
    seat: PlayerId,
) -> ScopedDiscardStep {
    let scoped = if template.multi_target.is_some() {
        // CR 109.5 + CR 608.2e: Bind the chosen member, retaining the
        // spell's controller for forced-action restrictions and caster reads.
        let mut bound = template.clone();
        bound.set_scoped_player_recursive(seat);
        bound.set_unpinned_targets(vec![TargetRef::Player(seat)]);
        bound
    } else {
        super::bind_scoped_seat(template, original_controller, seat)
    };
    let Effect::Discard {
        count,
        target,
        filter,
        ..
    } = &scoped.effect
    else {
        return ScopedDiscardStep::Noop;
    };
    // CR 701.9b + CR 608.2d: `UpTo` is the may-pick-fewer flag, not a count.
    let up_to = template.optional || count.peel_up_to().1;
    let floor = discard_floor(&scoped.effect);
    let (player, pool) = match player_hand_discard_pool(state, &scoped, target, filter.as_ref()) {
        Ok(PlayerHandDiscardPool::Eligible { player, cards }) => (player, cards),
        // CR 608.2b + CR 701.9a + CR 609.3: no player, or a player no spell or
        // ability can force to discard, discards nothing.
        Ok(PlayerHandDiscardPool::NoPlayer | PlayerHandDiscardPool::Muzzled { .. }) | Err(_) => {
            return ScopedDiscardStep::Noop;
        }
    };
    // CR 608.2c + CR 107.1b: the count, read for the discarding player and
    // clamped at zero by the shared discard authority.
    let wanted = discard_count(state, &scoped, player) as usize;
    let count = if up_to {
        wanted
    } else {
        wanted.min(pool.len())
    };
    // The floor is 0 or 1 (the parser's only floors are "any number" and "one
    // or more"), so the empty-pool check covers a pool short of the floor.
    if pool.is_empty() || (count == 0 && !up_to) {
        ScopedDiscardStep::Noop
    } else if !up_to && pool.len() <= count {
        ScopedDiscardStep::Forced(pool)
    } else {
        ScopedDiscardStep::Prompt {
            player,
            count,
            up_to,
            min_count: floor,
            cards: pool,
        }
    }
}

fn set_scoped_discard_waiting_for(
    state: &mut GameState,
    template: &ResolvedAbility,
    player: PlayerId,
    count: usize,
    up_to: bool,
    min_count: usize,
    cards: Vec<ObjectId>,
) {
    state.set_waiting_for(WaitingFor::DiscardChoice {
        player,
        count,
        cards,
        source_id: template.source_id,
        effect_kind: EffectKind::from(&template.effect),
        up_to,
        min_count,
        unless_filter: None,
        discard_frame: None,
        // CR 101.4: a seat's pick belongs to the scoped clause, whose carrier
        // delivers every seat's discards together.
        occurrence_owner: Some(crate::types::game_state::DiscardOccurrenceOwner::EnclosingAction),
        // The carrier delivers and counts every seat's pick itself.
        noun: Some(crate::types::game_state::DiscardNoun::Unrestricted),
    });
}

/// CR 400.7: pin a chosen card to the object it is now, with its chooser.
fn selections_for(
    state: &GameState,
    chooser: PlayerId,
    cards: &[ObjectId],
) -> Vec<(PlayerId, ObjectIncarnationRef)> {
    cards
        .iter()
        .filter_map(|id| super::bounce::selection_for(state, chooser, *id))
        .collect()
}

/// CR 400.7: the pick is still that object, still in its owner's hand.
fn selection_is_in_hand(state: &GameState, pin: &ObjectIncarnationRef) -> bool {
    pin.is_current(state)
        && state
            .objects
            .get(&pin.object_id)
            .is_some_and(|object| object.zone == Zone::Hand)
}

/// CR 101.4 + CR 614.6: stage replacement approvals before delivering an
/// optional discard cohort. Mandatory discards use the existing specific-card
/// resolver. CR 400.7: a pick must still be the same occurrence in hand.
fn deliver_scoped_discards(
    state: &mut GameState,
    template: &ResolvedAbility,
    selections: Vec<(PlayerId, ObjectIncarnationRef)>,
    events: &mut Vec<GameEvent>,
    depth: u32,
) -> Result<super::ResolutionProgress, EffectError> {
    let cards: Vec<ObjectId> = selections
        .into_iter()
        .filter(|(_, pin)| selection_is_in_hand(state, pin))
        .map(|(_, pin)| pin.object_id)
        .collect();
    if cards.is_empty() {
        state.settled_discards_this_way = Some(Box::default());
        events.push(GameEvent::EffectResolved {
            kind: EffectKind::DiscardCard,
            source_id: template.source_id,
            subject: None,
        });
        return Ok(super::ResolutionProgress::Complete);
    }
    if template.optional {
        use crate::game::zone_pipeline::{
            move_objects_simultaneously_then, BatchMoveResult, ZoneMoveRequest,
        };
        let requests = cards
            .into_iter()
            .map(|id| ZoneMoveRequest::discard(id, Some((template.source_id, template.controller))))
            .collect();
        return Ok(
            match move_objects_simultaneously_then(state, requests, None, events) {
                BatchMoveResult::Done => super::ResolutionProgress::Complete,
                BatchMoveResult::NeedsChoice => super::ResolutionProgress::Waiting,
            },
        );
    }
    let cards = cards.into_iter().map(TargetRef::Object).collect();
    let delivery = scoped_discard_delivery_node(template, cards, DiscardCause::Effect);
    super::resolve_ability_chain_step(state, &delivery, events, depth)
}

/// CR 101.4 + CR 701.9a: the one specific-card discard node that delivers a
/// simultaneous instruction's collected hand picks (`cards`, already checked
/// to still be in hand). `cause` is the node's own (CR 118.12): `Effect` for
/// "each opponent discards a card", `Cost` for the discards chosen to pay a
/// CR 118.12a unless-cost (`simultaneous_unless`), which Library-of-Leng-class
/// replacements must not touch.
pub(super) fn scoped_discard_delivery_node(
    template: &ResolvedAbility,
    cards: Vec<TargetRef>,
    cause: DiscardCause,
) -> ResolvedAbility {
    let mut delivery = template.clone();
    delivery.effect = Effect::DiscardCard {
        count: cards.len() as u32,
        target: TargetFilter::ParentTarget,
    };
    delivery.multi_target = None;
    delivery.targets = cards;
    delivery.context.discard_cause = cause;
    delivery.optional = false;
    delivery.sub_ability = None;
    delivery
}

/// CR 101.4: walk `remaining` in APNAP order, collecting each seat's choice
/// without discarding anything. Parks on the first seat with a real choice;
/// otherwise delivers the batch.
fn collect_scoped_discard_choices(
    state: &mut GameState,
    template: &ResolvedAbility,
    original_controller: PlayerId,
    mut remaining: Vec<PlayerId>,
    mut selections: Vec<(PlayerId, ObjectIncarnationRef)>,
    events: &mut Vec<GameEvent>,
    depth: u32,
) -> Result<Option<super::ResolutionProgress>, EffectError> {
    while let Some(&seat) = remaining.first() {
        match scoped_discard_step(state, template, original_controller, seat) {
            ScopedDiscardStep::Noop => {}
            ScopedDiscardStep::Forced(cards) => {
                selections.extend(selections_for(state, seat, &cards));
            }
            ScopedDiscardStep::Prompt {
                player,
                count,
                up_to,
                min_count,
                cards,
            } => {
                let order = if crate::game::topology::side_takes_shared_turn(state, seat) {
                    let eligible: Vec<_> = remaining
                        .iter()
                        .copied()
                        .filter(|&seat| {
                            matches!(
                                scoped_discard_step(state, template, original_controller, seat),
                                ScopedDiscardStep::Prompt { .. }
                            )
                        })
                        .collect();
                    crate::game::turns::apnap_team_order_prompt(state, &eligible)
                } else {
                    None
                };
                if let Some(prompt) = order {
                    state.set_waiting_for(prompt);
                } else {
                    remaining.remove(0);
                    set_scoped_discard_waiting_for(
                        state, template, player, count, up_to, min_count, cards,
                    );
                }
                state.pending_player_scope_choice = Some(PendingPlayerScopeChoice {
                    ability: Box::new(template.clone()),
                    remaining_players: remaining,
                    selections,
                    announced_discarders: Default::default(),
                });
                return Ok(None);
            }
        }
        remaining.remove(0);
    }
    deliver_scoped_discards(state, template, selections, events, depth).map(Some)
}

pub(crate) fn awaits_team_order(state: &GameState) -> bool {
    state
        .pending_player_scope_choice
        .as_ref()
        .is_some_and(|pending| matches!(pending.ability.effect, Effect::Discard { .. }))
}

pub(crate) fn choose_team_order(state: &mut GameState, seat: PlayerId) -> Result<(), EffectError> {
    let pending = state
        .pending_player_scope_choice
        .as_ref()
        .expect("discard order requires the scoped carrier");
    let template = &pending.ability;
    let ScopedDiscardStep::Prompt {
        player,
        count,
        up_to,
        min_count,
        cards,
    } = scoped_discard_step(state, template, template.controller, seat)
    else {
        return Err(EffectError::InvalidParam(
            "No discard choice for that player".into(),
        ));
    };
    if !pending.remaining_players.contains(&seat) || !crate::game::players::is_alive(state, seat) {
        return Err(EffectError::InvalidParam(
            "No remaining discard choice for that player".into(),
        ));
    }
    let template = template.clone();
    state
        .pending_player_scope_choice
        .as_mut()
        .expect("carrier stays installed")
        .remaining_players
        .retain(|&player| player != seat);
    set_scoped_discard_waiting_for(state, &template, player, count, up_to, min_count, cards);
    Ok(())
}

/// Entry from the `player_scope` fan-out for a bare scoped discard.
pub(super) fn start_player_scope_choices(
    state: &mut GameState,
    template: &ResolvedAbility,
    original_controller: PlayerId,
    matching_players: &[PlayerId],
    events: &mut Vec<GameEvent>,
    depth: u32,
) -> Result<super::ResolutionProgress, EffectError> {
    let events_before = events.len();
    let Some(progress) = collect_scoped_discard_choices(
        state,
        template,
        original_controller,
        matching_players.to_vec(),
        Vec::new(),
        events,
        depth,
    )?
    else {
        return Ok(super::ResolutionProgress::Waiting);
    };
    if matches!(progress, super::ResolutionProgress::Complete) {
        // CR 608.2c: a clause that needed no prompt publishes its per-player
        // table, zero-filled over every player it applied to, as one result. A
        // clause that parked for a choice publishes none, as the per-seat
        // interactive route never did.
        let counts = super::previous_effect_counts_by_player_from_events(
            EffectKind::DiscardCard,
            template.source_id,
            &events[events_before..],
        )
        .map(|counts| super::fill_zero_contributors(counts, matching_players));
        super::install_previous_effect_counts_by_player(state, counts, false);
    }
    Ok(progress)
}

/// Whether the open carrier belongs to a scoped discard of `source_id`.
pub(crate) fn carrier_collects_discard(state: &GameState, source_id: ObjectId) -> bool {
    state
        .pending_player_scope_choice
        .as_ref()
        .is_some_and(|pending| {
            pending.ability.source_id == source_id
                && matches!(pending.ability.effect, Effect::Discard { .. })
        })
}

/// CR 101.4: record `chooser`'s answer and continue the APNAP walk.
pub(crate) fn advance_pending_player_scope_discard_choice(
    state: &mut GameState,
    chooser: PlayerId,
    chosen: &[ObjectId],
    events: &mut Vec<GameEvent>,
) -> Result<PendingPlayerScopeDiscardOutcome, EffectError> {
    let Some(mut pending) = state.pending_player_scope_choice.take() else {
        return Ok(PendingPlayerScopeDiscardOutcome::WaitingForNextChoice);
    };
    pending
        .selections
        .extend(selections_for(state, chooser, chosen));
    let original_controller = pending.ability.controller;
    let events_before = events.len();
    // Delivery reads `waiting_for` to tell a replacement pause from completion:
    // the answered prompt is gone, so priority is what stands until one parks.
    state.set_waiting_for(WaitingFor::Priority { player: chooser });
    let progress = collect_scoped_discard_choices(
        state,
        &pending.ability,
        original_controller,
        pending.remaining_players,
        pending.selections,
        events,
        1,
    )?;
    Ok(match progress {
        None => PendingPlayerScopeDiscardOutcome::WaitingForNextChoice,
        Some(_) if !matches!(state.waiting_for, WaitingFor::Priority { .. }) => {
            PendingPlayerScopeDiscardOutcome::PausedForReplacement
        }
        Some(_) => PendingPlayerScopeDiscardOutcome::Completed {
            events_before,
            events_after: events.len(),
        },
    })
}

/// What a departure did to an open player-scope discard
/// (`reconcile_player_scope_discard`).
pub(crate) enum PlayerScopeDiscardReconciliation {
    /// No carrier, or its open prompt still stands for a living player, or the
    /// carrier was only pruned.
    Unchanged,
    /// The current chooser left. Their prompt was republished with the only
    /// answer it admits (no card); answering it continues the instruction.
    Settle,
    /// The carrier binds no open prompt and its acting player left; nothing can
    /// continue it, so it is dropped without completion.
    Retired,
}

/// CR 800.4a + CR 101.4: reconcile an open player-scope discard with the
/// players still in the game. A departed player makes no further choice and
/// discards nothing; a pick whose card left its hand (with its departed owner,
/// CR 800.4a) is a new object the instruction no longer finds (CR 400.7). A
/// surviving chooser's hand is unaffected by another player's departure, so
/// their open prompt stands.
pub(crate) fn reconcile_player_scope_discard(
    state: &mut GameState,
) -> PlayerScopeDiscardReconciliation {
    let Some(mut pending) = state
        .pending_player_scope_choice
        .take_if(|pending| matches!(pending.ability.effect, Effect::Discard { .. }))
    else {
        return PlayerScopeDiscardReconciliation::Unchanged;
    };
    let source_id = pending.ability.source_id;
    let order_chooser = match &state.waiting_for {
        WaitingFor::NamedChoice {
            player,
            choice_type: crate::types::ability::ChoiceType::Player { .. },
            source: None,
            ..
        } => Some(*player),
        _ => None,
    };
    let open_chooser = match &state.waiting_for {
        WaitingFor::DiscardChoice {
            player,
            source_id: prompt_source,
            effect_kind: EffectKind::Discard,
            ..
        } if *prompt_source == source_id => Some(*player),
        _ => None,
    };
    pending
        .remaining_players
        .retain(|player| crate::game::players::is_alive(state, *player));
    pending.selections.retain(|(chooser, pin)| {
        crate::game::players::is_alive(state, *chooser) && selection_is_in_hand(state, pin)
    });
    // CR 800.4a + CR 805.6: replay a team order after pruning the roster.
    // An empty internal answer records no discard and reuses the same drain.
    if let Some(chooser) = order_chooser {
        set_scoped_discard_waiting_for(state, &pending.ability, chooser, 0, false, 0, Vec::new());
        state.pending_player_scope_choice = Some(pending);
        return PlayerScopeDiscardReconciliation::Settle;
    }
    let Some(chooser) = open_chooser else {
        let actor_departed = state
            .waiting_for
            .acting_player()
            .is_some_and(|player| !crate::game::players::is_alive(state, player));
        if actor_departed {
            return PlayerScopeDiscardReconciliation::Retired;
        }
        state.pending_player_scope_choice = Some(pending);
        return PlayerScopeDiscardReconciliation::Unchanged;
    };
    let template = (*pending.ability).clone();
    state.pending_player_scope_choice = Some(pending);
    if crate::game::players::is_alive(state, chooser) {
        return PlayerScopeDiscardReconciliation::Unchanged;
    }
    // CR 800.4a: a player who has left the game makes no choice.
    set_scoped_discard_waiting_for(state, &template, chooser, 0, false, 0, Vec::new());
    PlayerScopeDiscardReconciliation::Settle
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::engine::apply_as_current;
    use crate::game::zones::create_object;
    use crate::types::ability::{CardSelectionMode, QuantityExpr, TypedFilter};
    use crate::types::actions::GameAction;
    use crate::types::card_type::CoreType;
    use crate::types::identifiers::CardId;

    /// SYNTHETIC: no printed card says "each player [may] discard one or more
    /// land cards"; the nearest printed card is Flux ("Each player discards any
    /// number of cards, then draws that many cards.", floor 0, not optional).
    /// The parser emits `min_count` from the shared quantifier arm under any
    /// player scope, so this per-seat path honors it (`discard_floor`); the
    /// optional variant exists only as the collector's negative reach guard.
    fn scoped_land_discard(optional: bool) -> ResolvedAbility {
        let mut ability = ResolvedAbility::new(
            Effect::Discard {
                // A fixed ceiling keeps the seat's prompt independent of the
                // controller's (empty) hand.
                count: QuantityExpr::up_to(QuantityExpr::Fixed { value: 2 }),
                target: TargetFilter::Controller,
                selection: CardSelectionMode::Chosen,
                unless_filter: None,
                filter: Some(TargetFilter::Typed(TypedFilter::land())),
                min_count: 1,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        ability.optional = optional;
        ability
    }

    fn land_in_hand(state: &mut GameState, id: u64, owner: PlayerId) -> ObjectId {
        let card = create_object(state, CardId(id), owner, "Forest".into(), Zone::Hand);
        state
            .objects
            .get_mut(&card)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Land);
        card
    }

    /// SYNTHETIC: no printed card says "each player discards one or more land
    /// cards"; the parser can emit this shape under a player scope (shared
    /// quantifier arm). A non-optional "one or more" discard (floor from the
    /// card text) prompts the seat with floor 1, so zero cards is rejected and
    /// one land is accepted.
    #[test]
    fn scoped_floored_discard_prompts_with_the_floor() {
        // Reach guards: the non-optional floored template is collected on this
        // path; an optional "up to" template is not (an optional discard is
        // collected only with a fixed count of one, which has no floor).
        assert!(should_collect_player_scope_choices(&scoped_land_discard(
            false
        )));
        assert!(!should_collect_player_scope_choices(&scoped_land_discard(
            true
        )));

        let mut state = GameState::new_two_player(42);
        let land = land_in_hand(&mut state, 1, PlayerId(1));
        let other_land = land_in_hand(&mut state, 2, PlayerId(1));
        let template = scoped_land_discard(false);

        // Production entry: the player-scope fan-out hands the scoped clause to the collector,
        // which publishes the seat's prompt and parks the `PendingPlayerScopeChoice` carrier.
        let mut events = Vec::new();
        let progress = start_player_scope_choices(
            &mut state,
            &template,
            PlayerId(0),
            &[PlayerId(1)],
            &mut events,
            0,
        )
        .expect("the collector parks on the seat's choice");
        assert!(matches!(
            progress,
            crate::game::effects::ResolutionProgress::Waiting
        ));
        let WaitingFor::DiscardChoice {
            player,
            cards,
            up_to,
            min_count,
            ..
        } = &state.waiting_for
        else {
            panic!(
                "a seat holding two lands must be prompted, got {:?}",
                state.waiting_for
            );
        };
        assert_eq!(*player, PlayerId(1));
        assert!(*up_to);
        assert_eq!(*min_count, 1, "the collector must publish the card's floor");
        assert!(cards.contains(&land) && cards.contains(&other_land));
        assert!(
            state.pending_player_scope_choice.is_some(),
            "the scoped carrier holds the clause while the seat chooses"
        );

        assert!(
            apply_as_current(&mut state, GameAction::SelectCards { cards: vec![] }).is_err(),
            "zero cards is below the floor of one"
        );
        assert!(
            state.pending_player_scope_choice.is_some(),
            "a refused answer leaves the carrier parked"
        );
        apply_as_current(&mut state, GameAction::SelectCards { cards: vec![land] })
            .expect("one land meets the floor");
        assert!(
            state.pending_player_scope_choice.is_none(),
            "the accepted answer settles through the carrier"
        );
        assert_eq!(state.objects[&land].zone, Zone::Graveyard);
        assert_eq!(state.objects[&other_land].zone, Zone::Hand);

        // Control for the pre-existing `pool.is_empty()` guard (fails if that
        // guard is removed; makes no floor claim): a seat holding no land
        // discards nothing.
        let mut no_land = GameState::new_two_player(42);
        create_object(
            &mut no_land,
            CardId(1),
            PlayerId(1),
            "Bear".into(),
            Zone::Hand,
        );
        assert!(matches!(
            scoped_discard_step(&no_land, &template, PlayerId(0), PlayerId(1)),
            ScopedDiscardStep::Noop
        ));
    }
}
