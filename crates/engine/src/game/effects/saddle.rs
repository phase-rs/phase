//! CR 702.171b: effect-level "becomes saddled" resolver.
//!
//! Distinct from the Saddle keyword's activated ability (CR 702.171a,
//! resolved in `stack.rs` as `KeywordAction::Saddle`, which is paid by tapping
//! creatures with total power N or greater): this handler grants the saddled
//! designation directly, without paying the saddle cost. It backs "becomes
//! saddled" instructions — Guidelight Matrix's `{2}, {T}: Target Mount you
//! control becomes saddled`, Kolodin's `Whenever a Mount you control enters, it
//! becomes saddled`, and Alacrian Armory's combat trigger.
//!
//! CR 702.171c: the creatures that *saddle* a permanent are recorded as the
//! cost is paid, not here. An effect-granted saddle has no such creatures, so
//! the `Saddled` event carries an empty creature list.

use crate::game::game_object::ObjectIncarnationRefExt;
use crate::types::ability::{
    Effect, EffectError, EffectKind, ResolvedAbility, TargetFilter, TargetRef,
};
use crate::types::events::GameEvent;
use crate::types::game_state::GameState;
use crate::types::identifiers::{ObjectId, ObjectIncarnationRef};
use crate::types::zones::Zone;

/// CR 702.171b: grant the designation only to a present permanent and report
/// the riders that paid. An effect that grants the designation directly
/// supplies no riders.
pub fn mark_saddled(
    state: &mut GameState,
    source: ObjectIncarnationRef,
    saddling_creatures: Vec<ObjectId>,
    events: &mut Vec<GameEvent>,
) {
    let mount_id = source.object_id;
    let Some(mount) = state.objects.get_mut(&mount_id) else {
        return;
    };
    if mount.zone != Zone::Battlefield {
        return;
    }
    // CR 400.7: a Mount that left and returned is a new object, not the saddle ability's source.
    let same_incarnation = ObjectIncarnationRef::from_object(mount) == source;
    // Preserve the engine's resolution-time report guard on the battlefield slot.
    if mount.is_saddled {
        return;
    }
    // CR 400.7 + CR 702.26b: only the original, phased-in Mount can gain
    // the designation. A report without a recipient requires paying creatures.
    let mount_id = if same_incarnation && !mount.is_phased_out() {
        mount.is_saddled = true;
        Some(mount_id)
    } else if !saddling_creatures.is_empty() {
        None
    } else {
        return;
    };
    // CR 702.171c + CR 707.10: copies share one payment. Only a resolution
    // that reports the riders consumes their pending report on the stack.
    crate::game::stack::consume_shared_saddle_payment(state, source, &saddling_creatures);
    events.push(GameEvent::Saddled {
        mount_id,
        source: Some(source),
        creatures: saddling_creatures,
    });
}

/// Resolve the object target(s) of a `BecomeSaddled` effect. Mirrors the
/// canonical `resolve_defined_or_targets` chokepoint in `counters.rs`:
/// - `LastCreated` → the most recently created token ids
/// - `SelfRef` → the source (a "~ becomes saddled" self-anaphor)
/// - `ParentTarget` → the bound parent referent, including authoritative emptiness,
///   before any unassigned event/attached-host fallback
/// - other event-context refs (`TriggeringSource` — Kolodin's "it becomes saddled"
///   Mount-enters trigger) resolve via `resolve_event_context_targets`
/// - otherwise → the announced object targets (Guidelight Matrix's chosen Mount)
fn resolve_object_targets(state: &GameState, ability: &ResolvedAbility) -> Vec<ObjectId> {
    let Effect::BecomeSaddled { target } = &ability.effect else {
        return Vec::new();
    };
    // CR 608.2b: preserve a bound ParentTarget before event/attached-host
    // fallback; the shared authority also preserves an unavailable binding.
    if matches!(target, TargetFilter::ParentTarget) {
        return crate::game::targeting::resolved_targets(ability, target, state)
            .into_iter()
            .filter_map(|target| match target {
                TargetRef::Object(id) => Some(id),
                TargetRef::Player(_) => None,
            })
            .collect();
    }
    if matches!(target, TargetFilter::LastCreated) {
        return state.last_created_token_ids.clone();
    }
    // CR 608.2c: the printed-name anaphor always resolves to the source.
    if matches!(target, TargetFilter::SelfRef) {
        return ability.self_ref_binding(state).into_iter().collect();
    }
    // CR 608.2c: a triggered "it becomes saddled" binds "it" to a context ref
    // (`TriggeringSource`) that resolves from the trigger event — not from an
    // announced target slot. `resolve_event_context_targets` reads the event;
    // it returns empty for a plain targeted effect, which then falls through to
    // the announced targets below.
    // CR 400.7 + CR 608.2k: an event subject binds only while it can be found.
    if let Some(ids) = crate::game::targeting::bound_event_referent_objects(state, ability, target)
    {
        return ids;
    }
    let event_targets =
        crate::game::targeting::resolve_event_context_targets(state, target, ability.source_id);
    if !event_targets.is_empty() {
        return event_targets
            .into_iter()
            .filter_map(|t| match t {
                TargetRef::Object(id) => Some(id),
                TargetRef::Player(_) => None,
            })
            .collect();
    }
    ability
        .targets
        .iter()
        .filter_map(|t| match t {
            TargetRef::Object(id) => Some(*id),
            _ => None,
        })
        .collect()
}

/// CR 702.171b: resolver for `Effect::BecomeSaddled` — the target permanent(s)
/// gain the saddled designation until end of turn (cleared at cleanup / on
/// leaving the battlefield by `reset_for_battlefield_exit`). No saddling
/// creatures are recorded because no saddle cost was paid.
pub fn resolve(
    state: &mut GameState,
    ability: &ResolvedAbility,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    for object_id in resolve_object_targets(state, ability) {
        if let Some(source) = state
            .objects
            .get(&object_id)
            .map(ObjectIncarnationRef::from_object)
        {
            mark_saddled(state, source, Vec::new(), events);
        }
    }
    events.push(GameEvent::EffectResolved {
        kind: EffectKind::BecomeSaddled,
        source_id: ability.source_id,
        subject: None,
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::zones::create_object;
    use crate::types::card_type::CoreType;
    use crate::types::identifiers::{CardId, ObjectId};
    use crate::types::player::PlayerId;

    fn battlefield_mount(state: &mut GameState) -> ObjectId {
        let id = create_object(
            state,
            CardId(1),
            PlayerId(0),
            "Test Mount".to_string(),
            Zone::Battlefield,
        );
        let obj = state.objects.get_mut(&id).unwrap();
        obj.card_types.core_types.push(CoreType::Creature);
        obj.card_types.subtypes.push("Mount".to_string());
        obj.set_copiable_base_power(Some(0));
        obj.set_copiable_base_toughness(Some(4));
        obj.set_power(Some(0));
        obj.set_toughness(Some(4));
        id
    }

    #[test]
    fn become_saddled_marks_explicit_object_target() {
        let mut state = GameState::new_two_player(42);
        let mount = battlefield_mount(&mut state);
        let ability = ResolvedAbility::new(
            Effect::BecomeSaddled {
                target: TargetFilter::Any,
            },
            vec![TargetRef::Object(mount)],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        assert!(state.objects[&mount].is_saddled);
        // CR 702.171c: an effect-granted saddle records no saddling creatures.
        assert!(state.objects[&mount].saddled_by.is_empty());
        assert!(events.iter().any(
            |e| matches!(e, GameEvent::Saddled { mount_id, creatures, .. } if *mount_id == Some(mount) && creatures.is_empty())
        ));
    }

    #[test]
    fn become_saddled_self_ref_targets_source() {
        let mut state = GameState::new_two_player(42);
        let mount = battlefield_mount(&mut state);
        let ability = ResolvedAbility::new(
            Effect::BecomeSaddled {
                target: TargetFilter::SelfRef,
            },
            vec![],
            mount,
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();
        assert!(state.objects[&mount].is_saddled);
    }

    #[test]
    fn become_saddled_resolves_announced_object_target() {
        // CR 115.1: a real `Typed(Mount)` target slot ("Target Mount you control
        // becomes saddled") binds the chosen object via `ability.targets`, the
        // path Guidelight Matrix takes once a target is announced.
        let mut state = GameState::new_two_player(42);
        let mount = battlefield_mount(&mut state);
        let other = battlefield_mount(&mut state);
        let ability = ResolvedAbility::new(
            Effect::BecomeSaddled {
                target: TargetFilter::Any,
            },
            vec![TargetRef::Object(mount)],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();
        assert!(state.objects[&mount].is_saddled);
        // Only the announced target is saddled, not every Mount.
        assert!(!state.objects[&other].is_saddled);
    }

    #[test]
    fn mark_saddled_noop_off_battlefield() {
        // CR 702.171b: only permanents can become saddled — an object not on the
        // battlefield is not marked and no event fires.
        let mut state = GameState::new_two_player(42);
        let id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Exiled Mount".to_string(),
            Zone::Exile,
        );
        let source = ObjectIncarnationRef::from_object(&state.objects[&id]);
        let mut events = Vec::new();
        mark_saddled(&mut state, source, Vec::new(), &mut events);
        assert!(!state.objects[&id].is_saddled);
        assert!(events.is_empty());
    }

    #[test]
    fn saddle_payment_records_payers_without_duplicates() {
        // CR 702.171c: payment records each rider once; resolution records none.
        let mut state = GameState::new_two_player(42);
        let mount = battlefield_mount(&mut state);
        let source = ObjectIncarnationRef::from_object(&state.objects[&mount]);
        let rider = create_object(
            &mut state,
            CardId(55),
            PlayerId(0),
            "Rider".to_string(),
            Zone::Battlefield,
        );
        let rider_ref = ObjectIncarnationRef::from_object(&state.objects[&rider]);
        let mut events = Vec::new();
        mark_saddled(&mut state, source, vec![rider], &mut events);
        mark_saddled(&mut state, source, vec![rider], &mut events);
        assert!(state.objects[&mount].saddled_by.is_empty());
        crate::game::engine::record_saddle_payment(&mut state, mount, &[rider]);
        crate::game::engine::record_saddle_payment(&mut state, mount, &[rider]);
        assert_eq!(state.objects[&mount].saddled_by, vec![rider_ref]);
        // CR 702.171b: "becomes saddled" is a false→true transition — re-saddling
        // an already-saddled mount must not re-fire the trigger. Exactly one
        // `GameEvent::Saddled` is emitted across both calls. This assertion fails
        // if the transition guard in `mark_saddled` is removed.
        let saddled_events = events
            .iter()
            .filter(
                |e| matches!(e, GameEvent::Saddled { mount_id, .. } if *mount_id == Some(mount)),
            )
            .count();
        assert_eq!(saddled_events, 1);
    }
}
