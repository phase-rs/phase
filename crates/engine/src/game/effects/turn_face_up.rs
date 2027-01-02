use crate::game::printed_cards::restore_face_down_stash;
use crate::types::ability::{Effect, EffectError, EffectKind, ResolvedAbility, TargetFilter};
use crate::types::card_type::CoreType;
use crate::types::events::GameEvent;
use crate::types::game_state::{CardIdentityRules, GameState};
use crate::types::identifiers::ObjectId;
use crate::types::zones::Zone;

/// CR 116.2b + CR 708.7: the single eligibility authority for turning a
/// face-down object face up — the object exists, is face down, and no active
/// `CantBeTurnedFaceUp` static (Karlov Watchdog) prohibits it. Shared by the
/// resolver and the described resolution-choice candidate scan so the two
/// cannot drift.
pub(crate) fn object_can_be_turned_face_up(state: &GameState, id: ObjectId) -> bool {
    state.objects.get(&id).is_some_and(|obj| obj.face_down)
        && !crate::game::morph::is_blocked_by_cant_be_turned_face_up(state, id)
}

/// CR 115.10a + CR 608.2d + CR 116.2b + CR 708.7: the battlefield objects an
/// untargeted described turn-face-up may choose: filter-matching and eligible
/// to be turned face up. Plain filter scan, never targeting legality (a choice
/// is not a target; CR 115.10a).
pub(crate) fn resolution_choice_candidates(
    state: &GameState,
    ability: &ResolvedAbility,
    target: &TargetFilter,
) -> Vec<ObjectId> {
    super::resolution_choice_candidates(state, ability, target, |id| {
        object_can_be_turned_face_up(state, id)
    })
}

/// CR 608.2d: an optional described turn-face-up with no eligible face-down
/// object is an impossible option and must not be offered.
pub(crate) fn optional_is_infeasible(state: &GameState, ability: &ResolvedAbility) -> bool {
    let Effect::TurnFaceUp { target } = &ability.effect else {
        return false;
    };
    super::awaits_resolution_object_choice(ability)
        && resolution_choice_candidates(state, ability, target).is_empty()
}

/// CR 406.3: Turn the card(s) referenced by `target` face up via a resolving
/// effect — distinct from the morph/disguise *special action* in
/// `game/morph.rs::turn_face_up`. Used by the Imprint "flip" cards — Clone
/// Shell, Summoner's Egg, Compleated Clone Shell, The Creation of Avacyn —
/// which exile a card face down and later "turn the exiled card face up".
///
/// A card exiled face down keeps its real identity in exile (the face-down
/// profile is applied only on battlefield entry — see
/// `zone_pipeline::apply_face_down_entry_profile`), so for those cards clearing
/// the face-down flag makes the card publicly visible and records it as the
/// resolution's revealed object. The conditional follow-up ("if it's a creature
/// card, put it onto the battlefield …") then reads the card's real type and
/// moves it. If a genuinely face-down carrier with a stored `back_face` is
/// targeted, its real characteristics are restored (CR 708.2a).
pub fn resolve(
    state: &mut GameState,
    ability: &ResolvedAbility,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    let target = match &ability.effect {
        Effect::TurnFaceUp { target } => target.clone(),
        _ => return Ok(()),
    };

    let object_ids = crate::game::effects::resolved_battlefield_object_ids(state, ability, &target);

    let rules = state.card_identity_rules;
    let mut restored_any = false;
    let mut turned_ids = Vec::new();
    let mut revealed_nonpermanents = Vec::new();
    for id in object_ids {
        if !object_can_be_turned_face_up(state, id) {
            continue;
        }
        // CR 701.40g + CR 701.58g: an unmerged battlefield face-down permanent
        // represented by an instant or sorcery card is revealed and left face
        // down instead of being turned face up (no TurnedFaceUp event, so
        // turn-face-up triggers do not fire). Merged permanents are not covered
        // by this guard (CR 731.2f/g remain outside this PR's claim). The exile
        // path below for Imprint flip cards (Clone Shell class) is unchanged.
        let represented_by_instant_or_sorcery = state.objects.get(&id).is_some_and(|obj| {
            obj.zone == Zone::Battlefield
                && obj.back_face.as_ref().is_some_and(|back| {
                    back.card_types
                        .core_types
                        .iter()
                        .any(|kind| matches!(kind, CoreType::Instant | CoreType::Sorcery))
                })
        });
        if represented_by_instant_or_sorcery {
            revealed_nonpermanents.push(id);
            continue;
        }
        if let Some(obj) = state.objects.get_mut(&id) {
            obj.clear_face_down_marks_record();
            obj.face_down = false;
            // The existing pile turn-up path does not turn individual components up.
            if obj.component_face_down != Some(true) || rules == CardIdentityRules::Lost {
                if let Some(back) = obj.back_face.take() {
                    restore_face_down_stash(obj, back);
                }
            }
            let incarnation = Some(obj.incarnation);
            let zone = Some(obj.zone);
            restored_any = true;
            turned_ids.push(id);
            events.push(GameEvent::TurnedFaceUp {
                object_id: id,
                incarnation,
                zone,
            });
        }
    }

    if !revealed_nonpermanents.is_empty() {
        let player = state
            .objects
            .get(&revealed_nonpermanents[0])
            .map_or(ability.controller, |obj| obj.controller);
        let card_names = revealed_nonpermanents
            .iter()
            .filter_map(|id| {
                state
                    .objects
                    .get(id)
                    .and_then(|obj| obj.back_face.as_ref())
                    .map(|back| back.name.clone())
            })
            .collect();
        let occurrences = state.disclosed_occurrences(&revealed_nonpermanents);
        events.push(GameEvent::CardsRevealed {
            player,
            card_ids: revealed_nonpermanents.clone(),
            card_names,
            occurrences,
        });
        super::record_revealed_result(state, revealed_nonpermanents);
    }

    if !turned_ids.is_empty() {
        // CR 708.8 + CR 406.3: turning a face-down permanent or face-down
        // exiled card face up shows it to all players. Record a transient
        // disclosure for local Undo without installing a persistent reveal
        // marker that would leak identity if the card later returns to hand
        // (CR 402.3).
        for &id in &turned_ids {
            state.record_face_down_disclosure(id);
        }
        super::record_revealed_result(state, turned_ids);
    }

    // CR 613: a turned-up card's restored characteristics require a layer
    // re-derive (mirrors the morph special-action path).
    if restored_any {
        crate::game::layers::mark_layers_full(state);
    }

    events.push(GameEvent::EffectResolved {
        kind: EffectKind::TurnFaceUp,
        source_id: ability.source_id,
        subject: None,
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::engine::apply_as_current;
    use crate::game::object_reads::Reader;
    use crate::game::zones::create_object;
    use crate::types::ability::{AbilityCondition, ControllerRef, TargetFilter, TargetRef};
    use crate::types::actions::GameAction;
    use crate::types::card_type::{CardType, CoreType};
    use crate::types::game_state::{ExileLink, ExileLinkKind};
    use crate::types::identifiers::{CardId, ObjectId};
    use crate::types::player::PlayerId;
    use crate::types::zones::{EtbTapState, Zone};

    fn linked_face_down_creature(state: &mut GameState) -> (ObjectId, ObjectId) {
        let source = create_object(
            state,
            CardId(100),
            PlayerId(0),
            "Clone Shell".to_string(),
            Zone::Battlefield,
        );
        let exiled = create_object(
            state,
            CardId(101),
            PlayerId(0),
            "Grizzly Bears".to_string(),
            Zone::Exile,
        );
        {
            let obj = state.objects.get_mut(&exiled).unwrap();
            obj.face_down = true;
            obj.card_types.core_types.push(CoreType::Creature);
            obj.base_card_types = obj.card_types.clone();
        }
        state.exile_links.push(ExileLink {
            source_id: source,
            exiled_id: exiled,
            kind: ExileLinkKind::TrackedBySource,
            supplier: None,
        });
        (source, exiled)
    }

    #[test]
    fn turn_face_up_resolves_implicit_exiled_by_source_and_reveals_it() {
        let mut state = GameState::new_two_player(42);
        let (source, exiled) = linked_face_down_creature(&mut state);
        let ability = ResolvedAbility::new(
            Effect::TurnFaceUp {
                target: TargetFilter::ExiledBySource,
            },
            vec![],
            source,
            PlayerId(0),
        );

        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        assert!(!state.objects[&exiled].face_down);
        assert_eq!(state.last_revealed_ids, vec![exiled]);
        assert!(events.iter().any(
            |event| matches!(event, GameEvent::TurnedFaceUp { object_id, .. } if *object_id == exiled)
        ));
    }

    #[test]
    fn turn_face_up_chain_feeds_creature_card_condition_and_target() {
        let mut state = GameState::new_two_player(42);
        let (source, exiled) = linked_face_down_creature(&mut state);
        let put_creature = ResolvedAbility::new(
            Effect::ChangeZone {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                origin: Some(Zone::Exile),
                destination: Zone::Battlefield,
                target: TargetFilter::ParentTarget,
                owner_library: false,
                enter_transformed: false,
                enters_under: Some(ControllerRef::You),
                enter_tapped: EtbTapState::Unspecified,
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
        .condition(AbilityCondition::RevealedHasCardType {
            card_types: vec![CoreType::Creature],
            additional_filter: None,
            subtype_filter: None,
        });
        let ability = ResolvedAbility::new(
            Effect::TurnFaceUp {
                target: TargetFilter::ExiledBySource,
            },
            vec![],
            source,
            PlayerId(0),
        )
        .sub_ability(put_creature);

        let mut events = Vec::new();
        crate::game::effects::resolve_ability_chain(&mut state, &ability, &mut events, 0).unwrap();

        let obj = &state.objects[&exiled];
        assert_eq!(obj.zone, Zone::Battlefield);
        assert_eq!(obj.controller, PlayerId(0));
        assert!(!obj.face_down);
        assert!(events
            .iter()
            .any(|event| matches!(event, GameEvent::ZoneChanged { object_id, to, .. } if *object_id == exiled && *to == Zone::Battlefield)));
    }

    #[test]
    fn turn_face_up_targets_battlefield_face_down_creature_via_filter() {
        // CR 708.7 + CR 708.8 (Bustle / Expose the Culprit class): a resolving "turn
        // <target> face up" effect aimed at a battlefield face-down creature
        // restores that permanent's real characteristics. No explicit target is
        // pre-resolved — the resolver must locate it by the face-down filter on
        // the battlefield. Reverting the parser/resolver wiring (so the target
        // never reaches the battlefield arm) leaves the permanent face down and
        // flips the `!face_down`/name assertions below.
        let mut state = GameState::new_two_player(42);
        let player = PlayerId(0);

        // Build the real creature, snapshot its face, then push it face down on
        // the battlefield — mirroring the manifest/morph battlefield entry so
        // back_face holds the genuine BackFaceData the resolver restores.
        let id = create_object(
            &mut state,
            CardId(7),
            player,
            "Real Beast".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&id).unwrap();
            obj.set_power(Some(5));
            obj.set_toughness(Some(4));
            obj.card_types = crate::types::card_type::CardType {
                supertypes: vec![],
                core_types: vec![CoreType::Creature],
                subtypes: vec!["Beast".to_string()],
            };
            let snapshot = crate::game::printed_cards::snapshot_object_face(obj);
            crate::game::morph::apply_face_down_creature_characteristics(
                obj,
                &crate::types::ability::FaceDownProfile::vanilla_2_2(),
            );
            obj.back_face = Some(snapshot);
        }

        let face_down_creature = TargetFilter::Typed(
            crate::types::ability::TypedFilter::creature()
                .properties(vec![crate::types::ability::FilterProp::FaceDown]),
        );
        let ability = ResolvedAbility::new(
            Effect::TurnFaceUp {
                target: face_down_creature,
            },
            vec![],
            id,
            player,
        );

        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        let obj = &state.objects[&id];
        assert!(
            !obj.face_down,
            "the face-down creature must be turned face up"
        );
        assert_eq!(obj.name, "Real Beast", "real face restored");
        assert_eq!(obj.power(Reader::Outside), Some(5));
        assert!(events
            .iter()
            .any(|e| matches!(e, GameEvent::TurnedFaceUp { object_id, .. } if *object_id == id)));
    }

    /// CR 116.2b + CR 708.7 (Etrata, Deadly Fugitive class): the granted
    /// activated ability "{2}{U}{B}: Turn this creature face up. ..." lowers its
    /// head clause to `Effect::TurnFaceUp { SelfRef }`, where the source IS the
    /// face-down permanent being turned up. Resolving it flips the source from
    /// face down to face up and restores its real characteristics.
    /// Discriminating: if the parser had left the head clause Unimplemented (the
    /// pre-fix state), no `TurnFaceUp` effect would resolve and the `!face_down`
    /// assertion would fail.
    #[test]
    fn granted_turn_face_up_ability_flips_source_face_up() {
        let mut state = GameState::new_two_player(42);
        let player = PlayerId(0);

        let id = create_object(
            &mut state,
            CardId(0xE712A),
            player,
            "Hidden Assassin".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&id).unwrap();
            obj.set_power(Some(3));
            obj.set_toughness(Some(3));
            obj.card_types = crate::types::card_type::CardType {
                supertypes: vec![],
                core_types: vec![CoreType::Creature],
                subtypes: vec!["Assassin".to_string()],
            };
            let snapshot = crate::game::printed_cards::snapshot_object_face(obj);
            crate::game::morph::apply_face_down_creature_characteristics(
                obj,
                &crate::types::ability::FaceDownProfile::cloaked_2_2(),
            );
            obj.back_face = Some(snapshot);
        }
        assert!(state.objects[&id].face_down);

        // The granted ability resolves with `target: SelfRef` and `source_id`
        // bound to the face-down creature itself.
        let ability = ResolvedAbility::new(
            Effect::TurnFaceUp {
                target: TargetFilter::SelfRef,
            },
            vec![],
            id,
            player,
        );

        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        let obj = &state.objects[&id];
        assert!(
            !obj.face_down,
            "the granted TurnFaceUp {{ SelfRef }} ability must flip the source face up"
        );
        assert_eq!(obj.name, "Hidden Assassin", "real face restored");
        assert!(obj.card_types.subtypes.iter().any(|i| i == "Assassin"));
        assert!(events
            .iter()
            .any(|e| matches!(e, GameEvent::TurnedFaceUp { object_id, .. } if *object_id == id)));
    }

    #[test]
    fn reveal_then_turn_face_up_chain_turns_up_creature_card() {
        // CR 701.20 + CR 700.1 (Hauntwoods Shrieker reveal ability): the parsed
        // chain is `Reveal { target: face-down permanent }` → (sub, optional,
        // condition RevealedHasCardType{Creature}) `TurnFaceUp { ParentTarget }`.
        // The reveal records `last_revealed_ids`; the engine injects that into
        // the sub-ability's targets and the RevealedHasCardType rider reads it.
        // Reverting the reveal's `last_revealed_ids` write (or removing Reveal
        // from `effect_writes_last_revealed_ids`) leaves the permanent face down
        // and flips the `!face_down` / name assertions.
        let mut state = GameState::new_two_player(42);
        let player = PlayerId(0);
        let source = create_object(
            &mut state,
            CardId(50),
            player,
            "Hauntwoods Shrieker".to_string(),
            Zone::Battlefield,
        );

        // A face-down creature on the battlefield (back_face is a real creature).
        let target_obj = create_object(
            &mut state,
            CardId(51),
            player,
            "Hidden Wurm".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&target_obj).unwrap();
            obj.set_power(Some(6));
            obj.set_toughness(Some(6));
            obj.card_types = CardType {
                supertypes: vec![],
                core_types: vec![CoreType::Creature],
                subtypes: vec!["Wurm".to_string()],
            };
            let snapshot = crate::game::printed_cards::snapshot_object_face(obj);
            crate::game::morph::apply_face_down_creature_characteristics(
                obj,
                &crate::types::ability::FaceDownProfile::vanilla_2_2(),
            );
            obj.back_face = Some(snapshot);
        }

        // Build the parsed chain shape: Reveal(target) → optional TurnFaceUp.
        let turn_up = ResolvedAbility::new(
            Effect::TurnFaceUp {
                target: TargetFilter::ParentTarget,
            },
            vec![],
            source,
            player,
        )
        .condition(AbilityCondition::RevealedHasCardType {
            card_types: vec![CoreType::Creature],
            additional_filter: None,
            subtype_filter: None,
        });
        let mut turn_up = turn_up;
        turn_up.optional = true;
        let ability = ResolvedAbility::new(
            Effect::Reveal {
                target: TargetFilter::ParentTarget,
            },
            // The reveal's own target is the face-down permanent (resolved by the
            // targeting pipeline for "reveal target face-down permanent").
            vec![TargetRef::Object(target_obj)],
            source,
            player,
        )
        .sub_ability(turn_up);

        let mut events = Vec::new();
        crate::game::effects::resolve_ability_chain(&mut state, &ability, &mut events, 0).unwrap();

        // The "you may" turn-up pauses for the controller's choice; accept it.
        if matches!(
            state.waiting_for,
            crate::types::game_state::WaitingFor::OptionalEffectChoice { .. }
        ) {
            apply_as_current(
                &mut state,
                GameAction::DecideOptionalEffect { accept: true },
            )
            .expect("accept the optional turn-face-up");
        }

        let obj = &state.objects[&target_obj];
        assert!(
            !obj.face_down,
            "the revealed creature card must be turned face up after accepting"
        );
        assert_eq!(obj.name, "Hidden Wurm", "real face restored on turn-up");
        assert_eq!(obj.power(Reader::Outside), Some(6));
    }

    /// Parse Etrata, Deadly Fugitive's full granted activated ability, build the
    /// resolved chain from the parsed definition, and return the head + "If you
    /// can't, exile it, …" rider chain. Shared by both runtime branches below so
    /// the regression drives the REAL parser output, not a hand-built chain.
    fn etrata_granted_resolved_chain(source: ObjectId, controller: PlayerId) -> ResolvedAbility {
        use crate::game::ability_utils::build_resolved_from_def;
        use crate::types::ability::ContinuousModification;
        let parsed = crate::parser::oracle::parse_oracle_text(
            "Deathtouch\nFace-down creatures you control have \"{2}{U}{B}: Turn this creature face up. If you can't, exile it, then you may cast the exiled card without paying its mana cost.\"\nWhenever an Assassin you control deals combat damage to an opponent, cloak the top card of that player's library.",
            "Etrata, Deadly Fugitive",
            &["Deathtouch".to_string()],
            &["Legendary".to_string(), "Creature".to_string()],
            &["Assassin".to_string()],
        );
        let def = parsed
            .statics
            .iter()
            .flat_map(|s| s.modifications.iter())
            .find_map(|m| match m {
                ContinuousModification::GrantAbility { definition } => Some(definition.clone()),
                _ => None,
            })
            .expect("Etrata must grant a quoted activated ability");
        build_resolved_from_def(&def, source, controller)
    }

    /// CR 708.7 + CR 608.2c (Etrata, Deadly Fugitive): when the granted
    /// "{2}{U}{B}: Turn this creature face up. If you can't, exile it, …" ability
    /// SUCCEEDS at turning the creature face up, the "If you can't" rider must NOT
    /// fire — the creature stays on the battlefield face up and is not exiled.
    ///
    /// Discriminating: the rider's condition is parsed as
    /// `Not { OptionalEffectPerformed }` (rewritten from the generic
    /// `Not { ZoneChangedThisWay }` because a successful turn-up changes no zone).
    /// `mandatory_parent_effect_performed` seeds the performed flag from the
    /// `TurnedFaceUp` event. Reverting EITHER the parser rewrite OR the
    /// `Effect::TurnFaceUp` arm in `mandatory_parent_effect_performed` makes the
    /// flag read false after success, the rider fires, and the `Zone::Battlefield`
    /// / `!face_down` assertions below flip (the creature gets exiled instead).
    #[test]
    fn etrata_granted_turn_face_up_success_does_not_exile() {
        let mut state = GameState::new_two_player(42);
        let player = PlayerId(0);

        let id = create_object(
            &mut state,
            CardId(0xE712B),
            player,
            "Hidden Assassin".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&id).unwrap();
            obj.set_power(Some(3));
            obj.set_toughness(Some(3));
            obj.card_types = crate::types::card_type::CardType {
                supertypes: vec![],
                core_types: vec![CoreType::Creature],
                subtypes: vec!["Assassin".to_string()],
            };
            let snapshot = crate::game::printed_cards::snapshot_object_face(obj);
            crate::game::morph::apply_face_down_creature_characteristics(
                obj,
                &crate::types::ability::FaceDownProfile::cloaked_2_2(),
            );
            obj.back_face = Some(snapshot);
        }
        assert!(state.objects[&id].face_down);

        let ability = etrata_granted_resolved_chain(id, player);
        let mut events = Vec::new();
        crate::game::effects::resolve_ability_chain(&mut state, &ability, &mut events, 0).unwrap();

        let obj = &state.objects[&id];
        assert!(
            !obj.face_down,
            "the turn-up succeeded, so the creature is face up"
        );
        assert_eq!(
            obj.zone,
            Zone::Battlefield,
            "a successful turn-up must NOT trigger the exile rider — the creature stays on the battlefield"
        );
        assert_eq!(obj.name, "Hidden Assassin", "real face restored");
    }

    /// CR 708.7 + CR 116.2b + CR 608.2c (Etrata under Karlov Watchdog): when a
    /// `CantBeTurnedFaceUp` static blocks the granted turn-up, the "If you can't"
    /// rider MUST fire — the creature stays face down and is exiled (the real
    /// can't-branch behavior).
    ///
    /// Discriminating: the turn-up emits no `TurnedFaceUp` event (blocked), so the
    /// performed flag stays false, `Not { OptionalEffectPerformed }` is true, and
    /// the exile rider runs. Reverting the `is_blocked_by_cant_be_turned_face_up`
    /// guard in `resolve` would turn the creature up and suppress the exile,
    /// flipping the `Zone::Exile` assertion.
    #[test]
    fn etrata_granted_turn_face_up_blocked_exiles() {
        use crate::types::ability::{ControllerRef, FilterProp, StaticDefinition, TypedFilter};
        use crate::types::statics::StaticMode;

        let mut state = GameState::new_two_player(42);
        let etrata_controller = PlayerId(1);
        let watchdog_controller = PlayerId(0);

        // P1 controls a face-down creature granted Etrata's ability.
        let id = create_object(
            &mut state,
            CardId(0xE712C),
            etrata_controller,
            "Hidden Assassin".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&id).unwrap();
            obj.set_power(Some(3));
            obj.set_toughness(Some(3));
            obj.card_types = crate::types::card_type::CardType {
                supertypes: vec![],
                core_types: vec![CoreType::Creature],
                subtypes: vec!["Assassin".to_string()],
            };
            let snapshot = crate::game::printed_cards::snapshot_object_face(obj);
            crate::game::morph::apply_face_down_creature_characteristics(
                obj,
                &crate::types::ability::FaceDownProfile::cloaked_2_2(),
            );
            obj.back_face = Some(snapshot);
        }

        // P0 controls a Karlov-Watchdog-class static: "Permanents your opponents
        // control can't be turned face up during your turn." It is P0's turn.
        let watchdog = create_object(
            &mut state,
            CardId(0x4A13),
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
        state.active_player = watchdog_controller;
        assert!(
            crate::game::morph::is_blocked_by_cant_be_turned_face_up(&state, id),
            "the watchdog static must prohibit the turn-up before resolution"
        );

        let ability = etrata_granted_resolved_chain(id, etrata_controller);
        let mut events = Vec::new();
        crate::game::effects::resolve_ability_chain(&mut state, &ability, &mut events, 0).unwrap();

        // The blocked turn-up emits no `TurnedFaceUp`, so the performed flag stays
        // false and the "If you can't, exile it" rider runs: the creature is
        // exiled from the battlefield.
        assert!(
            !events.iter().any(
                |e| matches!(e, GameEvent::TurnedFaceUp { object_id, .. } if *object_id == id)
            ),
            "the prohibition must block the turn-up (no TurnedFaceUp event)"
        );
        assert_eq!(
            state.objects[&id].zone,
            Zone::Exile,
            "a blocked turn-up fires the \"If you can't, exile it\" rider"
        );
    }

    #[test]
    fn turn_face_up_does_not_emit_event_for_already_face_up_card() {
        let mut state = GameState::new_two_player(42);
        let (source, exiled) = linked_face_down_creature(&mut state);
        state.objects.get_mut(&exiled).unwrap().face_down = false;
        let ability = ResolvedAbility::new(
            Effect::TurnFaceUp {
                target: TargetFilter::ExiledBySource,
            },
            vec![TargetRef::Object(exiled)],
            source,
            PlayerId(0),
        );

        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        assert!(state.last_revealed_ids.is_empty());
        assert!(!events.iter().any(
            |event| matches!(event, GameEvent::TurnedFaceUp { object_id, .. } if *object_id == exiled)
        ));
    }
}
