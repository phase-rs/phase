use crate::game::filter::{matches_target_filter, FilterContext};
use crate::game::game_object::ObjectIncarnationRefExt;
use crate::game::targeting;
use crate::types::ability::{
    Effect, EffectError, EffectKind, QuantityExpr, ResolvedAbility, TargetFilter,
    TokenAttackDestination,
};
use crate::types::events::GameEvent;
use crate::types::game_state::GameState;
use crate::types::identifiers::{ObjectId, ObjectIncarnationRef};
use crate::types::zones::Zone;

/// CR 509.1g + CR 506.3e + CR 707.2: Resolve `Effect::CopyTokenBlockingAttacker`.
///
/// For each attacking creature matched by `source_filter`, create a token that's
/// a copy of it (CR 707.2) and put that token onto the battlefield blocking the
/// attacker it copies (CR 506.3e + CR 509.1g). Mirror Match is the canonical
/// card. The created token ids are republished to `state.last_created_token_ids`
/// so a composed delayed trigger can exile "those tokens" at end of combat via
/// `TargetFilter::LastCreated`.
pub fn resolve(
    state: &mut GameState,
    ability: &ResolvedAbility,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    let (source_filter, owner) = match &ability.effect {
        Effect::CopyTokenBlockingAttacker {
            source_filter,
            owner,
        } => (source_filter.clone(), owner.clone()),
        _ => {
            return Err(EffectError::MissingParam(
                "CopyTokenBlockingAttacker".to_string(),
            ))
        }
    };

    // CR 508.1: resolve the attackers to copy. Non-targeting — evaluated against
    // the battlefield (or any zones the filter names) at resolution time, the
    // same way `Effect::CopyTokenOf`'s `source_filter` branch enumerates its
    // copy sources.
    let zones = {
        let explicit = source_filter.extract_zones();
        if explicit.is_empty() {
            vec![Zone::Battlefield]
        } else {
            explicit
        }
    };
    let filter_ctx = FilterContext::from_ability(ability);
    // CR 607.2a: a pile filter's direct `ExiledBySource` membership reads the link store once for this scan, not per candidate.
    let pile = crate::game::filter::scan_linked_pile(state, &source_filter, &filter_ctx);
    let filter_ctx = filter_ctx.scoped_to(&pile);
    let attacker_ids: Vec<ObjectId> = zones
        .into_iter()
        .flat_map(|zone| targeting::zone_object_ids(state, zone))
        .filter(|id| matches_target_filter(state, *id, &source_filter, &filter_ctx))
        .collect();

    let mut all_created: Vec<ObjectId> = Vec::new();
    for attacker_id in attacker_ids {
        // CR 707.2: create one token copy of this specific attacker, delegating
        // to the single-authority token-copy resolver so copiable values,
        // predefined abilities, and ETB events are handled identically to every
        // other copy-token effect.
        let copy_effect = Effect::CopyTokenOf {
            target: TargetFilter::Any,
            owner: owner.clone(),
            source_filter: Some(TargetFilter::SpecificObject { id: attacker_id }),
            enters_attacking: false,
            attack_destination: TokenAttackDestination::ControllerChooses,
            tapped: false,
            count: QuantityExpr::Fixed { value: 1 },
            extra_keywords: vec![],
            additional_modifications: vec![],
        };
        let copy_ability =
            ResolvedAbility::new(copy_effect, vec![], ability.source_id, ability.controller);
        // CR 509.4 + CR 614.1a + CR 614.6: pin the attacker each copy enters
        // blocking. The pin rides the copy spec through the replacement
        // pipeline, so a creation that pauses on an optional replacement still
        // places its block when token entry happens.
        let Some(blocking_attacker) = state
            .objects
            .get(&attacker_id)
            .map(ObjectIncarnationRef::from_object)
        else {
            continue;
        };
        crate::game::effects::token_copy::resolve_blocking(
            state,
            &copy_ability,
            blocking_attacker,
            events,
        )?;

        // CR 506.3a + CR 707.2: an animated attacker's copy may be a noncreature.
        // Track every created token for the delayed exile even if it can't block;
        // eligible copies already enter blocking their original through the pin.
        all_created.extend(state.last_created_token_ids.iter().copied());
    }

    // CR 603.7c + CR 701.36a: republish the full created-token set so a composed
    // "exile those tokens at end of combat" delayed trigger snapshots all copies
    // via `TargetFilter::LastCreated` rather than just the last loop iteration's.
    // A paused creation publishes its ids when it resumes; a completed effect
    // that created nothing must still clear a stale ledger from an earlier
    // effect so "those tokens" cannot bind them.
    if !super::waits_for_resolution_choice(&state.waiting_for) || !all_created.is_empty() {
        state.last_created_token_ids = all_created;
    }

    events.push(GameEvent::EffectResolved {
        kind: EffectKind::CopyTokenOf,
        source_id: ability.source_id,
        subject: None,
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::combat::{AttackTarget, AttackerInfo, CombatState};
    use crate::game::zones::create_object;
    use crate::types::ability::{ControllerRef, FilterProp, TypedFilter};
    use crate::types::card_type::{CardType, CoreType};
    use crate::types::identifiers::CardId;
    use crate::types::player::PlayerId;

    /// CR 506.3e + CR 509.1g: For each creature attacking the controller, a copy
    /// token is created and put onto the battlefield blocking that attacker. The
    /// attacker becomes blocked and the created tokens are published for the
    /// "those tokens" anaphor.
    #[test]
    fn copies_and_blocks_each_attacker() {
        let mut state = GameState::new_two_player(42);
        let defender = PlayerId(0); // Mirror Match's controller (defending player).
        let aggressor = PlayerId(1);

        // Two creatures controlled by the aggressor, attacking the defender.
        let make_attacker = |state: &mut GameState, name: &str| {
            let id = create_object(
                state,
                CardId(1),
                aggressor,
                name.to_string(),
                Zone::Battlefield,
            );
            let obj = state.objects.get_mut(&id).unwrap();
            obj.set_copiable_base_power(Some(2));
            obj.set_copiable_base_toughness(Some(2));
            obj.set_power(Some(2));
            obj.set_toughness(Some(2));
            obj.base_card_types = CardType {
                supertypes: vec![],
                core_types: vec![CoreType::Creature],
                subtypes: vec![],
            };
            obj.card_types = obj.base_card_types.clone();
            id
        };
        let atk_a = make_attacker(&mut state, "Grizzly Bears");
        let atk_b = make_attacker(&mut state, "Hill Giant");

        let mut combat = CombatState::default();
        combat.attackers.push(AttackerInfo::new(
            atk_a,
            AttackTarget::Player(defender),
            defender,
        ));
        combat.attackers.push(AttackerInfo::new(
            atk_b,
            AttackTarget::Player(defender),
            defender,
        ));
        state.combat = Some(combat);

        // Mirror Match: copy + block each creature attacking the controller.
        let source_filter =
            TargetFilter::Typed(
                TypedFilter::creature().properties(vec![FilterProp::Attacking {
                    scope: Default::default(),
                    defender: Some(ControllerRef::You),
                }]),
            );
        let ability = ResolvedAbility::new(
            Effect::CopyTokenBlockingAttacker {
                source_filter,
                owner: TargetFilter::Controller,
            },
            vec![],
            create_object(
                &mut state,
                CardId(2),
                defender,
                "Mirror Match".to_string(),
                Zone::Stack,
            ),
            defender,
        );

        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        // Two copy tokens were created, controlled by the defender.
        assert_eq!(state.last_created_token_ids.len(), 2);
        for token_id in &state.last_created_token_ids {
            let token = &state.objects[token_id];
            assert!(token.is_token, "created object is a token");
            assert_eq!(
                token.controller, defender,
                "copy is controlled by Mirror Match's controller"
            );
            assert!(!token.tapped, "blocking copy is not tapped");
        }

        // Both attackers are now blocked, each by exactly one created copy.
        let combat = state.combat.as_ref().unwrap();
        for atk in [atk_a, atk_b] {
            let info = combat
                .attackers
                .iter()
                .find(|a| a.object_id == atk)
                .unwrap();
            assert!(info.blocked, "attacker {atk:?} became blocked");
            assert_eq!(
                combat.blocker_assignments[&atk].len(),
                1,
                "one blocker per attacker"
            );
        }
        // The two blockers are the two created tokens.
        let blockers: std::collections::HashSet<_> =
            combat.blocker_to_attacker.keys().copied().collect();
        let created: std::collections::HashSet<_> =
            state.last_created_token_ids.iter().copied().collect();
        assert_eq!(blockers, created, "every created copy is a blocker");
    }
}
