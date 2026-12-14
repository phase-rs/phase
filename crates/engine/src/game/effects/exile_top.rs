use crate::game::quantity::resolve_quantity_with_targets;
use crate::game::zone_pipeline::{self, ZoneMoveRequest};
use crate::types::ability::{
    Effect, EffectError, EffectKind, LibraryInstructionActor, LibraryPosition,
    ParentTargetMissingReason, ResolvedAbility,
};
use crate::types::events::GameEvent;
use crate::types::game_state::GameState;
use crate::types::zones::Zone;

pub fn resolve(
    state: &mut GameState,
    ability: &ResolvedAbility,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    let (count, player_filter, position, face_down, actor) = match &ability.effect {
        Effect::ExileTop {
            count,
            player,
            position,
            face_down,
            actor,
        } => (
            // Use resolve_quantity_with_targets so that TargetZoneCardCount (and
            // DivideRounded wrapping it) can resolve against the targeted player.
            // CR 107.1b: clamp a negative result to zero before the `as usize`
            // cast — a subtractive count would otherwise wrap huge, and the
            // downstream library-size `min` would exile the entire library
            // instead of nothing. Mirrors the guard in `draw.rs` / `discard.rs`.
            resolve_quantity_with_targets(state, count, ability).max(0) as usize,
            player.clone(),
            position,
            *face_down,
            actor.clone(),
        ),
        _ => return Err(EffectError::MissingParam("ExileTop count".to_string())),
    };

    // CR 115.1: Mirror Draw/Mill/Discard — context-ref filters (Controller, etc.)
    // must consult state slots, not `ability.targets`. Otherwise a chained
    // sub-ability's "exile the top N cards of your library" would inherit the
    // parent's Player target and exile from the wrong library.
    let Some(target_player) = super::resolve_player_for_context_ref(state, ability, &player_filter)
    else {
        // CR 608.2b + CR 609.3: a missing player exiles nothing, the same verdict an empty library hands on.
        state.last_parent_target_missing_reason = Some(ParentTargetMissingReason::ExileTop);
        return Ok(());
    };
    // CR 608.2c: the player performing this exile — the controller unless the
    // instruction names its subject ("that player exiles that card"), who is
    // the player whose library it is. Rides each move request so the delivery
    // that settles a card in exile records who followed the instruction (CR 608.2c).
    // Under a distributive fan-out (player_scope), `ability.controller` rebinds to the
    // iterating seat while `ability.original_controller` retains the printed controller (CR 109.5).
    let actor = match actor {
        LibraryInstructionActor::Controller => {
            ability.original_controller.unwrap_or(ability.controller)
        }
        LibraryInstructionActor::LibraryPlayer => target_player,
        // CR 608.2c + CR 115.1: a named subject other than the library's owner
        // ("Target opponent looks at the top card of your library, then exiles
        // it face down") performs the exile. A subject that no longer names a
        // player (an illegal target) exiles nothing (CR 608.2b).
        LibraryInstructionActor::Player { player } => {
            let Some(subject) = super::resolve_player_for_context_ref(state, ability, &player)
            else {
                state.last_parent_target_missing_reason = Some(ParentTargetMissingReason::ExileTop);
                return Ok(());
            };
            subject
        }
    };

    // CR 701.17b: A player can't mill/exile more cards than are in their library;
    // exile as many as possible.
    let player = state
        .players
        .iter()
        .find(|p| p.id == target_player)
        .ok_or(EffectError::PlayerNotFound)?;
    let library = state.library_of(player.id);
    let count = count.min(library.len());
    let top_cards: Vec<_> = match position {
        // CR 401.2 + CR 701.13a: top/bottom are the two library edges an
        // exile instruction may name. Bottom iteration is bottommost-first,
        // preserving selected-pile order through the zone pipeline.
        LibraryPosition::Top => library.iter().take(count).copied().collect(),
        LibraryPosition::Bottom => library.iter().rev().take(count).copied().collect(),
        LibraryPosition::NthFromTop { .. }
        | LibraryPosition::BeneathTop { .. }
        | LibraryPosition::RandomWithinTop { .. } => {
            return Err(EffectError::MissingParam(
                "ExileTop requires top or bottom library position".to_string(),
            ))
        }
    };
    // CR 609.3 + CR 608.2c (issue #8798): this ExileTop's own outcome — never
    // a stale value from an earlier link — is what `apply_parent_chain_context`
    // relays to the immediate sub_ability. With nothing exiled, a chained
    // "that card" (`ParentTarget`) has no referent and must no-op rather than
    // fall back to this ability's source.
    state.last_parent_target_missing_reason = top_cards
        .is_empty()
        .then_some(ParentTargetMissingReason::ExileTop);
    let track_exiled_by_source =
        crate::game::exile_links::should_track_exiled_by_source(state, ability.source_id, ability);

    // CR 603.7: Tracked-set publishing for ExileTop is handled by the
    // generic chain processor in `effects::resolve_ability_chain` via
    // `affected_objects_from_events` (which already maps `ExileTop` to the
    // Exile destination zone). Publishing here as well would double-count
    // the moved objects in the unified set — see the
    // `compound_zone_change_chain_unifies_tracked_set` regression. Mirrors
    // `change_zone::resolve`, which likewise delegates publishing to the
    // chain processor.
    for object_id in top_cards {
        // CR 614.6: exile the top card via the zone-change pipeline so a
        // board-wide `Moved` exile redirect is consulted (none target Exile today
        // — behavior-preserving, future-proof). Exile-link tracking rides the
        // pipeline's `.track_exiled_by_source()` builder so the link is recorded by
        // the delivery tail ONLY if the card actually lands in exile — a `Moved`
        // redirect that sends it elsewhere correctly records no link (redirect-
        // safe), and the tail's `push_with_kind` keeps the per-turn rolling list in
        // lockstep exactly as the former caller-side `push_tracked_by_source` did.
        // No Exile-targeting `Moved` redirect exists in the current pool, so this
        // does not pause today. CR 616.1: a future Exile-targeting redirect could
        // surface an ordering choice mid-loop; park the prompt (mirrors
        // `exile_from_top_until`'s NeedsChoice arm) and return rather than
        // continuing to mutate/classify the remaining cards past a parked prompt.
        let mut request = ZoneMoveRequest::effect(object_id, Zone::Exile, ability.source_id)
            .actors(crate::game::zone_pipeline::MoveActors::performer_and_owner(
                actor,
            ));
        if track_exiled_by_source {
            request = request.track_exiled_by_source();
        }
        let result = zone_pipeline::move_object(state, request, events);
        if let zone_pipeline::ZoneMoveResult::NeedsChoice(player) = result {
            state.set_waiting_for(crate::game::replacement::replacement_choice_waiting_for(
                player, state,
            ));
            return Ok(());
        }
        // CR 406.3: The face-down mark stays in this caller's per-card epilogue —
        // there is no pipeline knob for it (CR 708 face-down profiles are
        // battlefield-only), so it is set directly after the move below.
        //
        // CR 406.3: A card exiled face down can't be examined by any player
        // except when instructions allow it. Set the moved object's
        // face-down state immediately after the zone change (mirrors the
        // foretell pattern in `casting.rs`) so `visibility.rs`'s
        // per-viewer redaction hides the card unless a separate effect grants
        // look permission (Necropotence / Bomat Courier / Asmodeus class).
        if face_down {
            if let Some(obj) = state.objects.get_mut(&object_id) {
                obj.face_down = true;
            }
        }
    }

    events.push(GameEvent::EffectResolved {
        kind: EffectKind::ExileTop,
        source_id: ability.source_id,
        subject: None,
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    use crate::game::zones::create_object;
    use crate::types::ability::{
        AbilityDefinition, AbilityKind, AggregateFunction, CardTypeSetSource, ControllerRef,
        FilterProp, LinkedExileScope, ManaProduction, ObjectProperty, QuantityExpr, QuantityRef,
        TargetFilter, TargetRef, TypeFilter, TypedFilter,
    };
    use crate::types::card_type::CoreType;
    use crate::types::identifiers::{CardId, ObjectId};
    use crate::types::player::PlayerId;

    fn make_exile_top_ability(count: u32) -> ResolvedAbility {
        make_exile_top_ability_at_position(count, LibraryPosition::Top)
    }

    fn make_exile_top_ability_at_position(
        count: u32,
        position: LibraryPosition,
    ) -> ResolvedAbility {
        ResolvedAbility::new(
            Effect::ExileTop {
                player: TargetFilter::Controller,
                count: QuantityExpr::Fixed {
                    value: count as i32,
                },
                position,
                face_down: false,
                actor: crate::types::ability::LibraryInstructionActor::Controller,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        )
    }

    #[test]
    fn exile_top_moves_top_card_of_controller_library() {
        let mut state = GameState::new_two_player(42);
        let top = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Top".to_string(),
            Zone::Library,
        );
        let bottom = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Bottom".to_string(),
            Zone::Library,
        );
        let ability = make_exile_top_ability(1);

        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        assert_eq!(
            state.objects.get(&top).map(|obj| obj.zone),
            Some(Zone::Exile)
        );
        assert_eq!(
            state.objects.get(&bottom).map(|obj| obj.zone),
            Some(Zone::Library)
        );
        assert!(state.exile_links.is_empty());
    }

    #[test]
    fn exile_top_tracks_when_source_has_linked_exile_mana_consumer() {
        let mut state = GameState::new_two_player(42);
        let source = create_object(
            &mut state,
            CardId(99),
            PlayerId(0),
            "Pit Style Land".to_string(),
            Zone::Battlefield,
        );
        state.objects.get_mut(&source).unwrap().abilities = Arc::new(vec![AbilityDefinition::new(
            AbilityKind::Activated,
            Effect::Mana {
                produced: ManaProduction::ChoiceAmongExiledColors {
                    source: LinkedExileScope::ThisObject,
                },
                restrictions: vec![],
                grants: vec![],
                expiry: None,
                target: None,
            },
        )]);
        let top = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Top".to_string(),
            Zone::Library,
        );
        let ability = ResolvedAbility::new(
            Effect::ExileTop {
                player: TargetFilter::Controller,
                count: QuantityExpr::Fixed { value: 1 },
                position: LibraryPosition::Top,
                face_down: false,
                actor: crate::types::ability::LibraryInstructionActor::Controller,
            },
            vec![],
            source,
            PlayerId(0),
        );

        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        assert_eq!(state.exile_links.len(), 1);
        assert_eq!(state.exile_links[0].exiled_id, top);
        assert_eq!(state.exile_links[0].source_id, source);
    }

    #[test]
    fn exile_top_triggering_player_uses_attacking_players_library() {
        let mut state = GameState::new_two_player(42);
        let controller_top = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Controller Top".to_string(),
            Zone::Library,
        );
        let opponent_top = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Opponent Top".to_string(),
            Zone::Library,
        );
        let attacker = create_object(
            &mut state,
            CardId(10),
            PlayerId(1),
            "Attacker".to_string(),
            Zone::Battlefield,
        );
        state.current_trigger_event = Some(GameEvent::AttackersDeclared {
            attacker_ids: vec![attacker],
            defending_player: PlayerId(0),
            attacks: vec![(
                attacker,
                crate::game::combat::AttackTarget::Player(PlayerId(0)),
            )],
            declaration_records: Vec::new(),
        });
        let ability = ResolvedAbility::new(
            Effect::ExileTop {
                player: TargetFilter::TriggeringPlayer,
                count: QuantityExpr::Fixed { value: 1 },
                position: LibraryPosition::Top,
                face_down: false,
                actor: crate::types::ability::LibraryInstructionActor::Controller,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );

        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        assert_eq!(
            state.objects.get(&opponent_top).map(|obj| obj.zone),
            Some(Zone::Exile)
        );
        assert_eq!(
            state.objects.get(&controller_top).map(|obj| obj.zone),
            Some(Zone::Library)
        );
    }

    #[test]
    fn exile_top_moves_multiple_cards() {
        let mut state = GameState::new_two_player(42);
        let top = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "First".to_string(),
            Zone::Library,
        );
        let second = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Second".to_string(),
            Zone::Library,
        );
        let third = create_object(
            &mut state,
            CardId(3),
            PlayerId(0),
            "Third".to_string(),
            Zone::Library,
        );
        let ability = make_exile_top_ability(2);

        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        assert_eq!(
            state.objects.get(&top).map(|obj| obj.zone),
            Some(Zone::Exile)
        );
        assert_eq!(
            state.objects.get(&second).map(|obj| obj.zone),
            Some(Zone::Exile)
        );
        assert_eq!(
            state.objects.get(&third).map(|obj| obj.zone),
            Some(Zone::Library)
        );
    }

    /// CR 401.2 + CR 701.13a: Bottom-of-library ExileTop selects from the
    /// library's opposite edge; the untouched top cards retain their exact
    /// top-to-bottom order.
    #[test]
    fn exile_top_bottom_position_exiles_bottom_cards_and_preserves_top_order() {
        let mut state = GameState::new_two_player(42);
        let first = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "First".to_string(),
            Zone::Library,
        );
        let second = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Second".to_string(),
            Zone::Library,
        );
        let third = create_object(
            &mut state,
            CardId(3),
            PlayerId(0),
            "Third".to_string(),
            Zone::Library,
        );
        let fourth = create_object(
            &mut state,
            CardId(4),
            PlayerId(0),
            "Fourth".to_string(),
            Zone::Library,
        );
        let ability = make_exile_top_ability_at_position(2, LibraryPosition::Bottom);

        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        assert_eq!(
            state.players[0].library.iter().copied().collect::<Vec<_>>(),
            vec![first, second],
            "the original top two cards remain in order"
        );
        assert_eq!(state.objects[&first].zone, Zone::Library);
        assert_eq!(state.objects[&second].zone, Zone::Library);
        assert_eq!(state.objects[&third].zone, Zone::Exile);
        assert_eq!(state.objects[&fourth].zone, Zone::Exile);
    }

    #[test]
    fn exile_top_controller_filter_does_not_inherit_parent_player_target() {
        // CR 115.1 regression: a chained ExileTop with `player: Controller`
        // must exile from the spell controller's library, not the parent's
        // inherited Player target.
        let mut state = GameState::new_two_player(42);
        let p0_top = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "P0 top".to_string(),
            Zone::Library,
        );
        let p1_top = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "P1 top".to_string(),
            Zone::Library,
        );

        let ability = ResolvedAbility::new(
            Effect::ExileTop {
                player: TargetFilter::Controller,
                count: QuantityExpr::Fixed { value: 1 },
                position: LibraryPosition::Top,
                face_down: false,
                actor: crate::types::ability::LibraryInstructionActor::Controller,
            },
            vec![TargetRef::Player(PlayerId(1))], // inherited parent target
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        assert_eq!(
            state.objects.get(&p0_top).map(|obj| obj.zone),
            Some(Zone::Exile),
            "P0's library top should be exiled (Controller filter resolves to caster)"
        );
        assert_eq!(
            state.objects.get(&p1_top).map(|obj| obj.zone),
            Some(Zone::Library),
            "P1's library must NOT be exiled — parent target inheritance must not override Controller filter"
        );
    }

    #[test]
    fn exile_top_dynamic_card_type_count_moves_that_many_cards() {
        let mut state = GameState::new_two_player(42);
        let source = create_object(
            &mut state,
            CardId(10),
            PlayerId(0),
            "Loot, the Key to Everything".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&source)
            .unwrap()
            .card_types
            .core_types = vec![CoreType::Creature];

        let artifact = create_object(
            &mut state,
            CardId(11),
            PlayerId(0),
            "Artifact".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&artifact)
            .unwrap()
            .card_types
            .core_types = vec![CoreType::Artifact];

        let enchantment = create_object(
            &mut state,
            CardId(12),
            PlayerId(0),
            "Enchantment".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&enchantment)
            .unwrap()
            .card_types
            .core_types = vec![CoreType::Enchantment];

        let creature = create_object(
            &mut state,
            CardId(13),
            PlayerId(0),
            "Creature".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&creature)
            .unwrap()
            .card_types
            .core_types = vec![CoreType::Creature];

        let top = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "First".to_string(),
            Zone::Library,
        );
        let second = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Second".to_string(),
            Zone::Library,
        );
        let third = create_object(
            &mut state,
            CardId(3),
            PlayerId(0),
            "Third".to_string(),
            Zone::Library,
        );
        let fourth = create_object(
            &mut state,
            CardId(4),
            PlayerId(0),
            "Fourth".to_string(),
            Zone::Library,
        );

        let ability = ResolvedAbility::new(
            Effect::ExileTop {
                player: TargetFilter::Controller,
                count: QuantityExpr::Ref {
                    qty: QuantityRef::DistinctCardTypes {
                        source: CardTypeSetSource::Objects {
                            filter: TargetFilter::Typed(
                                TypedFilter::new(TypeFilter::Permanent)
                                    .with_type(TypeFilter::Non(Box::new(TypeFilter::Land)))
                                    .controller(ControllerRef::You)
                                    .properties(vec![FilterProp::Another]),
                            ),
                        },
                    },
                },
                position: LibraryPosition::Top,
                face_down: false,
                actor: crate::types::ability::LibraryInstructionActor::Controller,
            },
            vec![],
            source,
            PlayerId(0),
        );

        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        assert_eq!(
            state.objects.get(&top).map(|obj| obj.zone),
            Some(Zone::Exile)
        );
        assert_eq!(
            state.objects.get(&second).map(|obj| obj.zone),
            Some(Zone::Exile)
        );
        assert_eq!(
            state.objects.get(&third).map(|obj| obj.zone),
            Some(Zone::Exile)
        );
        assert_eq!(
            state.objects.get(&fourth).map(|obj| obj.zone),
            Some(Zone::Library)
        );
    }

    #[test]
    fn exile_top_with_empty_library_resolves_without_error() {
        let mut state = GameState::new_two_player(42);
        let ability = make_exile_top_ability(3);

        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        assert!(events.iter().any(|e| matches!(
            e,
            GameEvent::EffectResolved {
                kind: EffectKind::ExileTop,
                ..
            }
        )));
    }

    /// CR 609.3 + CR 608.2c (issue #8798): an ExileTop that exiles nothing
    /// hands its `ParentTarget` child no referent, so it must publish the
    /// typed missing-referent reason for `apply_parent_chain_context` to relay.
    #[test]
    fn exile_top_with_empty_library_publishes_missing_parent_target_reason() {
        let mut state = GameState::new_two_player(42);
        let ability = make_exile_top_ability(1);

        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        assert_eq!(
            state.last_parent_target_missing_reason,
            Some(ParentTargetMissingReason::ExileTop)
        );
    }

    /// CR 608.2c: the reason reflects THIS ExileTop's outcome. A card actually
    /// exiled clears a stale reason left by an earlier link, so the chained
    /// "that card" consumer acts on the exiled card.
    #[test]
    fn exile_top_that_exiles_a_card_clears_a_stale_missing_reason() {
        let mut state = GameState::new_two_player(42);
        let top = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Top".to_string(),
            Zone::Library,
        );
        state.last_parent_target_missing_reason = Some(ParentTargetMissingReason::Dig);
        let ability = make_exile_top_ability(1);

        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        assert_eq!(
            state.objects.get(&top).map(|obj| obj.zone),
            Some(Zone::Exile),
            "reach guard: the top card must actually be exiled"
        );
        assert_eq!(state.last_parent_target_missing_reason, None);
    }

    /// CR 603.7 + CR 406.1: `ExileTop` must publish a tracked set when a
    /// downstream `CreateDelayedTrigger { uses_tracked_set: true }` consumes
    /// it. Necropotence / Bomat Courier / Asmodeus class: the recall delayed
    /// trigger binds via `TargetFilter::TrackedSet { id: 0 }` (sentinel
    /// resolved to the most recently published set on this resolution chain).
    /// Without the publish, the recall would have an empty set and never
    /// return the exiled card.
    #[test]
    fn exile_top_publishes_tracked_set_when_followed_by_recall_delayed_trigger() {
        use crate::types::ability::DelayedTriggerCondition;
        use crate::types::phase::Phase;

        let mut state = GameState::new_two_player(42);
        let top = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Top".to_string(),
            Zone::Library,
        );
        let _bottom = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Bottom".to_string(),
            Zone::Library,
        );

        // Build the Necropotence activated ability shape:
        // ExileTop -> sub_ability: CreateDelayedTrigger{uses_tracked_set: true,
        //   effect: ChangeZone{ origin: Exile, destination: Hand,
        //     target: TrackedSet{id: 0} }}
        let recall_inner = crate::types::ability::AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::ChangeZone {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                origin: Some(Zone::Exile),
                destination: Zone::Hand,
                target: TargetFilter::TrackedSet {
                    id: crate::types::identifiers::TrackedSetId(0),
                },
                enters_under: None,
                enter_transformed: false,
                enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                owner_library: false,
                enters_attacking: false,
                up_to: false,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                enters_modified_if: None,
            },
        );
        let delayed = ResolvedAbility::new(
            Effect::CreateDelayedTrigger {
                condition: DelayedTriggerCondition::AtNextPhaseForPlayer {
                    phase: Phase::End,
                    player: PlayerId(0),
                    gate: crate::types::ability::TurnGate::None,
                    binding: crate::types::ability::DelayedTriggerPlayerBinding::Controller,
                },
                effect: Box::new(recall_inner),
                uses_tracked_set: true,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );

        let mut top_ability = make_exile_top_ability(1);
        top_ability.sub_ability = Some(Box::new(delayed));

        // CR 603.7: Drive through `resolve_ability_chain` so the generic
        // chain processor's tracked-set publish runs (mirrors live game
        // resolution); the leaf `exile_top::resolve` deliberately delegates
        // publishing to the chain layer to avoid double-counting.
        let mut events = Vec::new();
        crate::game::effects::resolve_ability_chain(&mut state, &top_ability, &mut events, 0)
            .unwrap();

        // The top card moved to exile.
        assert_eq!(
            state.objects.get(&top).map(|obj| obj.zone),
            Some(Zone::Exile)
        );

        // And a tracked set was published containing exactly that card so the
        // delayed-trigger recall can later resolve it.
        assert!(
            !state.tracked_object_sets.is_empty(),
            "expected ExileTop to publish a tracked set when followed by a uses_tracked_set delayed trigger",
        );
        let any_set_contains_top = state
            .tracked_object_sets
            .values()
            .any(|ids| ids.contains(&top));
        assert!(
            any_set_contains_top,
            "the published tracked set must contain the exiled object ({top:?}), got {:?}",
            state.tracked_object_sets,
        );
    }

    /// CR 406.3: `Effect::ExileTop { face_down: true }` must flip the
    /// exiled object's `face_down` flag so `visibility.rs` can redact the
    /// card unless a separate effect grants look permission (Necropotence /
    /// Bomat Courier / Asmodeus the Archfiend / Knowledge Vault class).
    #[test]
    fn exile_top_face_down_sets_object_face_down_flag() {
        let mut state = GameState::new_two_player(42);
        let top = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Top".to_string(),
            Zone::Library,
        );

        let ability = ResolvedAbility::new(
            Effect::ExileTop {
                player: TargetFilter::Controller,
                count: QuantityExpr::Fixed { value: 1 },
                position: LibraryPosition::Top,
                face_down: true,
                actor: crate::types::ability::LibraryInstructionActor::Controller,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );

        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        let obj = state.objects.get(&top).expect("object should exist");
        assert_eq!(obj.zone, Zone::Exile);
        assert!(
            obj.face_down,
            "expected face_down=true on the exiled object after `Effect::ExileTop {{ face_down: true }}`",
        );
    }

    /// CR 609.3 + CR 202.3 + CR 120.1: Ensnared by the Mara's losing branch —
    /// "that player exiles the top four cards of their library and ~ deals
    /// damage equal to the total mana value of those exiled cards to that
    /// player." The `ExileTop` publishes a tracked set (because its `DealDamage`
    /// sub-ability references it via `TrackedSetAggregate`); the chained
    /// `DealDamage` then sums the exiled cards' mana values from that set.
    /// Discriminating: a fifth library card (MV 8) is NOT among the exiled four
    /// and must not be summed.
    #[test]
    fn exile_top_then_deal_damage_sums_mana_value_of_those_exiled_cards() {
        let mut state = GameState::new_two_player(42);

        // Top four cards (exiled): mana values 1, 2, 3, 4 → sum 10.
        for (i, mv) in [1u32, 2, 3, 4].iter().enumerate() {
            let id = create_object(
                &mut state,
                CardId(i as u64 + 1),
                PlayerId(0),
                format!("Card{i}"),
                Zone::Library,
            );
            state.objects.get_mut(&id).unwrap().mana_cost =
                crate::types::mana::ManaCost::generic(*mv);
        }
        // Fifth card (NOT exiled): mana value 8 — must be excluded from the sum.
        let untouched = create_object(
            &mut state,
            CardId(99),
            PlayerId(0),
            "Untouched".to_string(),
            Zone::Library,
        );
        state.objects.get_mut(&untouched).unwrap().mana_cost =
            crate::types::mana::ManaCost::generic(8);

        let damage = ResolvedAbility::new(
            Effect::DealDamage {
                amount: QuantityExpr::Ref {
                    qty: QuantityRef::PropertyAggregate(
                        crate::types::ability::PropertyAggregate::new(
                            AggregateFunction::Sum,
                            ObjectProperty::ManaValue,
                            crate::types::ability::CardTypeSetSource::TrackedSet {
                                set: crate::types::ability::TrackedAnaphorSource::ChainSet,
                                caused_by: None,
                                filter: None,
                            },
                        )
                        .expect("statically valid property aggregate"),
                    ),
                },
                target: TargetFilter::Controller,
                damage_source: None,
                excess: None,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );

        let mut exile = make_exile_top_ability(4);
        exile.sub_ability = Some(Box::new(damage));

        let starting_life = state
            .players
            .iter()
            .find(|p| p.id == PlayerId(0))
            .unwrap()
            .life;

        // CR 603.7: Drive through `resolve_ability_chain` so the chain processor
        // publishes ExileTop's tracked set before the DealDamage sub-ability
        // reads it (mirrors live resolution).
        let mut events = Vec::new();
        crate::game::effects::resolve_ability_chain(&mut state, &exile, &mut events, 0).unwrap();

        let ending_life = state
            .players
            .iter()
            .find(|p| p.id == PlayerId(0))
            .unwrap()
            .life;
        assert_eq!(
            starting_life - ending_life,
            10,
            "TrackedSetAggregate must sum exactly the four exiled cards' mana values (1+2+3+4=10), excluding the untouched MV-8 card",
        );

        // Sanity: the fifth card stayed in the library (only four were exiled).
        assert_eq!(
            state.objects.get(&untouched).map(|obj| obj.zone),
            Some(Zone::Library)
        );
    }

    /// CR 406.3: A face-up `Effect::ExileTop` must leave `face_down`
    /// untouched (default `false`) so cards exiled face up — the Cascade /
    /// Impulse / Adventure class — remain inspectable by every player.
    #[test]
    fn exile_top_face_up_does_not_set_face_down_flag() {
        let mut state = GameState::new_two_player(42);
        let top = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Top".to_string(),
            Zone::Library,
        );

        let ability = ResolvedAbility::new(
            Effect::ExileTop {
                player: TargetFilter::Controller,
                count: QuantityExpr::Fixed { value: 1 },
                position: LibraryPosition::Top,
                face_down: false,
                actor: crate::types::ability::LibraryInstructionActor::Controller,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );

        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        let obj = state.objects.get(&top).expect("object should exist");
        assert_eq!(obj.zone, Zone::Exile);
        assert!(
            !obj.face_down,
            "face-up ExileTop must not flip the object's `face_down` flag",
        );
    }

    /// CR 107.1b: an exile-top count that resolves negative must clamp to 0, not
    /// wrap through the `as usize` cast and exile the whole library. Revert-probe:
    /// without the `.max(0)` the downstream library-size `min` exiles the target's
    /// entire library instead of nothing.
    #[test]
    fn exile_top_negative_count_clamps_to_zero() {
        use crate::types::ability::PlayerScope;

        let mut state = GameState::new_two_player(7);
        // Controller (P0): 1 card in hand, 2 in library. Opponent (P1): 3 in hand.
        create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Hand".into(),
            Zone::Hand,
        );
        create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "LibA".into(),
            Zone::Library,
        );
        create_object(
            &mut state,
            CardId(3),
            PlayerId(0),
            "LibB".into(),
            Zone::Library,
        );
        for i in 0..3u64 {
            create_object(
                &mut state,
                CardId(10 + i),
                PlayerId(1),
                "Theirs".into(),
                Zone::Hand,
            );
        }

        // count = HandSize{You} − HandSize{Opponent} = 1 − 3 = −2.
        let count = QuantityExpr::Sum {
            exprs: vec![
                QuantityExpr::Ref {
                    qty: QuantityRef::HandSize {
                        player: PlayerScope::Controller,
                    },
                },
                QuantityExpr::Multiply {
                    factor: -1,
                    inner: Box::new(QuantityExpr::Ref {
                        qty: QuantityRef::HandSize {
                            player: PlayerScope::Opponent {
                                aggregate: AggregateFunction::Sum,
                            },
                        },
                    }),
                },
            ],
        };
        let ability = ResolvedAbility::new(
            Effect::ExileTop {
                player: TargetFilter::Controller,
                count,
                position: LibraryPosition::Top,
                face_down: false,
                actor: crate::types::ability::LibraryInstructionActor::Controller,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        assert_eq!(
            state.players[0].library.len(),
            2,
            "CR 107.1b: a negative exile-top count must exile 0, not the whole library"
        );
    }

    /// Resolve an `ExileTop` of P1's library (bound as the scoped "that
    /// player"), controlled by P0, with the given actor; return the exiled
    /// card's recorded exiling player.
    fn exiling_player_for_actor(actor: LibraryInstructionActor) -> Option<PlayerId> {
        let mut state = GameState::new_two_player(42);
        let top = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Top".to_string(),
            Zone::Library,
        );
        let mut ability = ResolvedAbility::new(
            Effect::ExileTop {
                player: TargetFilter::ScopedPlayer,
                count: QuantityExpr::Fixed { value: 1 },
                position: LibraryPosition::Top,
                face_down: false,
                actor,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        ability.scoped_player = Some(PlayerId(1));

        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        assert_eq!(state.objects[&top].zone, Zone::Exile);
        state.objects[&top].exiled_by
    }

    /// CR 608.2c: a controller-worded exile ("exile the top card of
    /// that player's library") is performed by the controller, even when a
    /// different affected player is scoped.
    #[test]
    fn exile_top_records_controller_for_controller_worded_instruction() {
        assert_eq!(
            exiling_player_for_actor(LibraryInstructionActor::Controller),
            Some(PlayerId(0))
        );
    }

    /// CR 608.2c: a subject-worded exile ("that player exiles the top
    /// card of their library") is performed by the player whose library it is.
    #[test]
    fn exile_top_records_library_player_for_subject_worded_instruction() {
        assert_eq!(
            exiling_player_for_actor(LibraryInstructionActor::LibraryPlayer),
            Some(PlayerId(1))
        );
    }

    /// CR 608.2c + CR 109.5: during distributive fan-out across opponents, the iterating
    /// seat rebinds `ability.controller` to each opponent in turn, but `original_controller`
    /// preserves the printed controller (CR 109.5). A controller-worded instruction must
    /// record the original controller as the exiling player, not the rebound opponent.
    #[test]
    fn exile_top_records_original_controller_during_distributive_fanout() {
        let mut state = GameState::new_two_player(42);
        let top = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Top".to_string(),
            Zone::Library,
        );
        let mut ability = ResolvedAbility::new(
            Effect::ExileTop {
                player: TargetFilter::Controller,
                count: QuantityExpr::Fixed { value: 1 },
                position: LibraryPosition::Top,
                face_down: false,
                actor: LibraryInstructionActor::Controller,
            },
            vec![],
            ObjectId(100),
            PlayerId(1), // rebound to opponent
        );
        ability.original_controller = Some(PlayerId(0)); // printed controller

        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        assert_eq!(state.objects[&top].zone, Zone::Exile);
        assert_eq!(
            state.objects[&top].exiled_by,
            Some(PlayerId(0)),
            "exiled_by must be original_controller (P0), not rebound controller (P1)"
        );
    }
}
