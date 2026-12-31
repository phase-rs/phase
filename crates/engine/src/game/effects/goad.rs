use crate::game::combat::goading_players_for_creature;
use crate::game::filter::{matches_target_filter, FilterContext};
use crate::types::ability::{Effect, EffectError, EffectKind, ResolvedAbility, TargetRef};
use crate::types::events::GameEvent;
use crate::types::game_state::GameState;
use crate::types::identifiers::ObjectId;
use crate::types::zones::Zone;

/// CR 701.15a: Goad a creature — until the goading player's next turn, the creature
/// is goaded. It must attack each combat if able and must attack a player other than
/// the goading player if able (CR 701.15b).
///
/// CR 701.15c: A creature can be goaded by multiple players, creating additional
/// combat requirements.
///
/// CR 701.15d: The same player goading a creature again has no effect,
/// including when an earlier cause came from a live transient or printed static.
pub fn resolve(
    state: &mut GameState,
    ability: &ResolvedAbility,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    for obj_id in goad_targets(state, ability) {
        // CR 701.15d: An existing cause from this player keeps its original
        // lifetime; a direct goad must not install a fresh next-turn deadline.
        if goading_players_for_creature(state, obj_id).contains(&ability.controller) {
            continue;
        }
        let Some(obj) = state.objects.get_mut(&obj_id) else {
            continue;
        };

        // CR 701.15a: Only goad creatures on the battlefield.
        if obj.zone != Zone::Battlefield {
            continue;
        }

        // CR 701.15a: Mark the creature as goaded by the controller of this effect.
        // CR 701.15c: A different player contributes an independent cause.
        obj.goaded_by.insert(ability.controller);
    }

    events.push(GameEvent::EffectResolved {
        kind: EffectKind::from(&ability.effect),
        source_id: ability.source_id,
        subject: None,
    });

    Ok(())
}

/// CR 701.15a: the creatures this effect goads.
///
/// SINGLE AUTHORITY: `resolve` marks exactly this list, and
/// `effects::affected_objects_from_events` publishes exactly this list as the
/// chain tracked set, so a downstream "those creatures can't block" or "for each
/// creature goaded this way" binds the creatures actually goaded. Goading emits
/// no per-object event, so the publish site has nothing to harvest — and
/// re-enumerating the head filter there would be a second authority rather than
/// the producer's own.
pub(crate) fn goad_targets(state: &GameState, ability: &ResolvedAbility) -> Vec<ObjectId> {
    if let Effect::GoadAll { target } = &ability.effect {
        let effective_filter = crate::game::effects::resolved_object_filter(state, ability, target);
        let ctx = FilterContext::from_ability(ability);
        let last_created = crate::game::filter::scan_last_created(state, &effective_filter, &ctx);
        let ctx = ctx.scoped_to_last_created(&last_created);
        return state
            .battlefield_phased_in_ids()
            .into_iter()
            .filter(|id| matches_target_filter(state, *id, &effective_filter, &ctx))
            .collect();
    }

    ability
        .targets
        .iter()
        .filter_map(|target| match target {
            TargetRef::Object(obj_id) => Some(*obj_id),
            TargetRef::Player(_) => None,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::game_object::ObjectIncarnationRefExt;
    use crate::game::zones::create_object;
    use crate::types::ability::{
        ContinuousModification, ControllerRef, Duration, Effect, TargetFilter, TargetRef,
        TypedFilter,
    };
    use crate::types::card_type::CoreType;
    use crate::types::game_state::TransientContinuousEffectBindings;
    use crate::types::identifiers::{CardId, ObjectId, ObjectIncarnationRef};
    use crate::types::player::PlayerId;
    use crate::types::statics::StaticMode;

    fn make_goad_ability(target: ObjectId, controller: PlayerId) -> ResolvedAbility {
        ResolvedAbility::new(
            Effect::Goad {
                target: TargetFilter::Any,
            },
            vec![TargetRef::Object(target)],
            ObjectId(100),
            controller,
        )
    }

    fn mark_creature(state: &mut GameState, object_id: ObjectId) {
        state
            .objects
            .get_mut(&object_id)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);
    }

    #[test]
    fn goad_marks_creature_with_goading_player() {
        let mut state = GameState::new_two_player(42);
        let target_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Bear".to_string(),
            Zone::Battlefield,
        );

        let ability = make_goad_ability(target_id, PlayerId(0));
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        let obj = state.objects.get(&target_id).unwrap();
        assert!(obj.goaded_by.contains(&PlayerId(0)));
        assert_eq!(obj.goaded_by.len(), 1);
    }

    #[test]
    fn goad_same_player_twice_is_idempotent() {
        let mut state = GameState::new_two_player(42);
        let target_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Bear".to_string(),
            Zone::Battlefield,
        );

        let ability = make_goad_ability(target_id, PlayerId(0));
        let mut events = Vec::new();

        // CR 701.15d: Same player goading again has no additional effect.
        resolve(&mut state, &ability, &mut events).unwrap();
        resolve(&mut state, &ability, &mut events).unwrap();

        let obj = state.objects.get(&target_id).unwrap();
        assert_eq!(obj.goaded_by.len(), 1);
    }

    #[test]
    fn resolved_designation_prevents_same_player_direct_regoad() {
        let mut state = GameState::new_two_player(42);
        let target = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Bear".to_string(),
            Zone::Battlefield,
        );
        mark_creature(&mut state, target);
        let recipient = ObjectIncarnationRef::from_object(&state.objects[&target]);
        state.add_transient_continuous_effect_with_bindings(
            target,
            PlayerId(0),
            Duration::UntilEndOfTurn,
            TargetFilter::SpecificObject { id: target },
            vec![ContinuousModification::AddStaticMode {
                mode: StaticMode::Goaded,
            }],
            None,
            TransientContinuousEffectBindings {
                affected_recipient: Some(recipient),
                duration_subject: None,
                granting_object: None,
                fixed_affected_set: None,
            },
        );
        assert!(
            crate::game::combat::goading_players_for_creature_gated(&state, target, false)
                .contains(&PlayerId(0))
        );
        assert!(state.objects[&target].goaded_by.is_empty());

        let mut events = Vec::new();
        resolve(
            &mut state,
            &make_goad_ability(target, PlayerId(0)),
            &mut events,
        )
        .unwrap();
        assert!(matches!(
            events.last(),
            Some(GameEvent::EffectResolved { .. })
        ));
        assert!(
            state.objects[&target].goaded_by.is_empty(),
            "the same player's already-live designation must not gain a new direct deadline"
        );

        resolve(
            &mut state,
            &make_goad_ability(target, PlayerId(1)),
            &mut events,
        )
        .unwrap();
        let goaders =
            crate::game::combat::goading_players_for_creature_gated(&state, target, false);
        assert_eq!(goaders.len(), 2);
        assert!(goaders.contains(&PlayerId(0)) && goaders.contains(&PlayerId(1)));
        assert_eq!(state.objects[&target].goaded_by.len(), 1);

        crate::game::layers::prune_end_of_turn_effects(&mut state);
        assert!(state.transient_continuous_effects.is_empty());
        let goaders =
            crate::game::combat::goading_players_for_creature_gated(&state, target, false);
        assert_eq!(goaders.len(), 1);
        assert!(goaders.contains(&PlayerId(1)));
        assert!(!goaders.contains(&PlayerId(0)));
        crate::game::layers::prune_until_next_turn_effects(&mut state, PlayerId(1));
        assert!(
            crate::game::combat::goading_players_for_creature_gated(&state, target, false)
                .is_empty()
        );
    }

    #[test]
    fn goad_multiple_players() {
        let mut state = GameState::new_two_player(42);
        let target_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Bear".to_string(),
            Zone::Battlefield,
        );

        let mut events = Vec::new();
        // CR 701.15c: Goaded by two different players.
        resolve(
            &mut state,
            &make_goad_ability(target_id, PlayerId(0)),
            &mut events,
        )
        .unwrap();
        resolve(
            &mut state,
            &make_goad_ability(target_id, PlayerId(1)),
            &mut events,
        )
        .unwrap();

        let obj = state.objects.get(&target_id).unwrap();
        assert!(obj.goaded_by.contains(&PlayerId(0)));
        assert!(obj.goaded_by.contains(&PlayerId(1)));
        assert_eq!(obj.goaded_by.len(), 2);
    }

    #[test]
    fn goad_all_marks_matching_creatures_without_explicit_targets() {
        let mut state = GameState::new_two_player(42);
        let opponent_creature_a = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Bear".to_string(),
            Zone::Battlefield,
        );
        let opponent_creature_b = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Wolf".to_string(),
            Zone::Battlefield,
        );
        let controller_creature = create_object(
            &mut state,
            CardId(3),
            PlayerId(0),
            "Cat".to_string(),
            Zone::Battlefield,
        );
        mark_creature(&mut state, opponent_creature_a);
        mark_creature(&mut state, opponent_creature_b);
        mark_creature(&mut state, controller_creature);
        let ability = ResolvedAbility::new(
            Effect::GoadAll {
                target: TargetFilter::Typed(
                    TypedFilter::creature().controller(ControllerRef::Opponent),
                ),
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );

        resolve(&mut state, &ability, &mut Vec::new()).unwrap();

        assert!(state
            .objects
            .get(&opponent_creature_a)
            .unwrap()
            .goaded_by
            .contains(&PlayerId(0)));
        assert!(state
            .objects
            .get(&opponent_creature_b)
            .unwrap()
            .goaded_by
            .contains(&PlayerId(0)));
        assert!(!state
            .objects
            .get(&controller_creature)
            .unwrap()
            .goaded_by
            .contains(&PlayerId(0)));
    }

    /// CR 701.15a + CR 701.15b: Maximum Carnage chapter I — "each creature
    /// attacks each combat if able and attacks a player other than you if able"
    /// prints the goad *requirement pair*, not the goad keyword action. Official
    /// ruling (2025-09-19): "that ability doesn't cause any creatures to become
    /// goaded. Effects that refer to 'goaded creatures' won't apply."
    ///
    /// So the parser must lower the line to `Effect::GenericEffect` carrying ONE
    /// `StaticDefinition` with both `AddStaticMode` mods, and resolving it must
    /// leave every creature's `goaded_by` empty while registering a transient
    /// continuous effect whose affected filter is still the INTACT broadcast
    /// `Typed` filter (CR 611.2c — the affected set stays dynamic).
    ///
    /// This is the inversion of the previous `…goads_every_creature…` test:
    /// restoring the `Effect::GoadAll` lowering in `subject.rs` fails the shape
    /// assertion, and restoring the goad resolver path fails `goaded_by`.
    #[test]
    fn maximum_carnage_chapter_one_creates_requirements_without_goading() {
        use crate::types::ability::ContinuousModification;
        use crate::types::statics::StaticMode;

        let parsed = crate::parser::parse_oracle_text(
            "Until your next turn, each creature attacks each combat if able and attacks a player other than you if able.",
            "Maximum Carnage",
            &[],
            &["Sorcery".to_string()],
            &[],
        );
        let (requirement_effect, ability_duration) = parsed
            .abilities
            .iter()
            .find_map(|def| match def.effect.as_ref() {
                effect @ Effect::GenericEffect { .. } => {
                    Some((effect.clone(), def.duration.clone()))
                }
                _ => None,
            })
            .expect("Maximum Carnage chapter I must parse to Effect::GenericEffect");

        let Effect::GenericEffect {
            static_abilities, ..
        } = &requirement_effect
        else {
            unreachable!("matched above")
        };
        assert_eq!(
            static_abilities.len(),
            1,
            "both requirements must ride ONE StaticDefinition so the affected \
             filter stays intact for both (CR 611.2c), got {static_abilities:?}"
        );
        assert_eq!(
            static_abilities[0].modifications,
            vec![
                ContinuousModification::AddStaticMode {
                    mode: StaticMode::MustAttack,
                },
                ContinuousModification::AddStaticMode {
                    mode: StaticMode::MustAttackAwayFromSource,
                },
            ],
            "CR 701.15b attaches exactly two combat requirements"
        );

        let mut state = GameState::new_two_player(42);
        let my_creature = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Bear".to_string(),
            Zone::Battlefield,
        );
        let opp_creature = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Wolf".to_string(),
            Zone::Battlefield,
        );
        for id in [my_creature, opp_creature] {
            state
                .objects
                .get_mut(&id)
                .unwrap()
                .card_types
                .core_types
                .push(CoreType::Creature);
        }

        let mut ability =
            ResolvedAbility::new(requirement_effect, vec![], ObjectId(100), PlayerId(0));
        ability.duration = ability_duration;
        crate::game::effects::effect::resolve(&mut state, &ability, &mut Vec::new()).unwrap();

        // CR 701.15a + the 2025-09-19 ruling: NO designation on either creature.
        for id in [my_creature, opp_creature] {
            assert!(
                state.objects[&id].goaded_by.is_empty(),
                "chapter I must not goad anything, got {:?}",
                state.objects[&id].goaded_by
            );
        }

        // CR 611.2c: the requirement rides one TCE whose affected filter is still
        // the broadcast `Typed` filter, so creatures entering later are bound too.
        let tce = state
            .transient_continuous_effects
            .iter()
            .find(|e| {
                e.modifications
                    .contains(&ContinuousModification::AddStaticMode {
                        mode: StaticMode::MustAttackAwayFromSource,
                    })
            })
            .expect("the requirement must register a transient continuous effect");
        assert!(
            matches!(tce.affected, TargetFilter::Typed(_)),
            "CR 611.2c: the affected filter must stay INTACT (not frozen to a \
             resolution-time SpecificObject set), got {:?}",
            tce.affected
        );
    }

    #[test]
    fn goad_nonexistent_target_is_skipped() {
        let mut state = GameState::new_two_player(42);
        let ability = make_goad_ability(ObjectId(999), PlayerId(0));
        let mut events = Vec::new();

        // Should succeed (no-op for missing targets, not an error).
        let result = resolve(&mut state, &ability, &mut events);
        assert!(result.is_ok());
    }

    #[test]
    fn goad_emits_effect_resolved() {
        let mut state = GameState::new_two_player(42);
        let target_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Bear".to_string(),
            Zone::Battlefield,
        );

        let ability = make_goad_ability(target_id, PlayerId(0));
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        assert!(events.iter().any(|e| matches!(
            e,
            GameEvent::EffectResolved {
                kind: EffectKind::Goad,
                ..
            }
        )));
    }
}
