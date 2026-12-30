use std::collections::HashSet;

use super::deal_damage::damage_context_from_ability;
use crate::game::filter::{damage_source_matches_filter, FilterContext};
use crate::game::game_object::ObjectIncarnationRefExt;
use crate::game::targeting;
use crate::types::ability::{Effect, EffectError, EffectKind, ResolvedAbility};
use crate::types::events::GameEvent;
use crate::types::game_state::{GameState, WaitingFor};
use crate::types::identifiers::{ObjectId, ObjectIncarnationRef};
use crate::types::zones::Zone;

/// CR 609.7a: Choose a source of damage. The engine offers permanents, stack
/// objects, command-zone objects, and the departed source of an ability on the
/// stack. Objects referred to only by delayed triggers or by effects waiting to
/// apply are future work.
pub fn resolve(
    state: &mut GameState,
    ability: &ResolvedAbility,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    let source_filter = match &ability.effect {
        Effect::ChooseDamageSource { source_filter } => source_filter.clone(),
        _ => {
            return Err(EffectError::InvalidParam(
                "expected ChooseDamageSource effect".to_string(),
            ))
        }
    };

    let options = damage_source_options(state, ability, &source_filter);
    state.set_waiting_for(WaitingFor::DamageSourceChoice {
        player: ability.controller,
        source_filter,
        options,
    });
    events.push(GameEvent::EffectResolved {
        kind: EffectKind::from(&ability.effect),
        source_id: ability.source_id,
        subject: None,
    });
    Ok(())
}

/// CR 609.7a + CR 609.7b: Enumerate the objects the controller may choose as a damage
/// source (see [`damage_source_references`]) matching `source_filter`. Shared with
/// `create_damage_replacement::resolve`, which prompts the same choice for an
/// inline "a source of your choice" one-shot damage replacement.
pub(crate) fn damage_source_options(
    state: &GameState,
    ability: &ResolvedAbility,
    source_filter: &crate::types::ability::TargetFilter,
) -> Vec<ObjectId> {
    let ctx = FilterContext::from_source_with_controller(ability.source_id, ability.controller);
    damage_source_references(state)
        .into_iter()
        .filter(|source| {
            damage_source_matches_filter(
                state,
                source.object_id,
                Some(source.incarnation),
                source_filter,
                &ctx,
            )
        })
        .map(|source| source.object_id)
        .collect()
}

/// CR 609.7a + CR 400.7: the object that choosing `source_id` as a damage source names.
pub(crate) fn damage_source_reference(
    state: &GameState,
    source_id: ObjectId,
) -> Option<ObjectIncarnationRef> {
    damage_source_references(state)
        .into_iter()
        .find(|source| source.object_id == source_id)
}

/// CR 609.7a: every object that may be chosen as a damage source, once per id. A card in one
/// of the zones offered is that object. Otherwise it is the departed source of an ability on
/// the stack ("even if that object is no longer in the zone it used to be in"), as the
/// incarnation that will deal the ability's damage, topmost ability first. A token that has
/// ceased to exist is left out: the choice shows each option as an object, and there is none
/// to show.
fn damage_source_references(state: &GameState) -> Vec<ObjectIncarnationRef> {
    let present = [Zone::Battlefield, Zone::Stack]
        .into_iter()
        .flat_map(|zone| targeting::zone_object_ids(state, zone))
        .chain(state.command_zone.iter().copied())
        .filter_map(|id| state.objects.get(&id))
        .map(ObjectIncarnationRef::from_object);
    let departed = state.stack.iter().rev().filter_map(|entry| {
        let context = damage_context_from_ability(state, entry.ability()?);
        let source = ObjectIncarnationRef::of(context.source_id, context.source_incarnation?);
        let object = state.objects.get(&source.object_id)?;
        (object.incarnation != source.incarnation).then_some(source)
    });
    let mut seen = HashSet::new();
    present
        .chain(departed)
        .filter(|source| seen.insert(source.object_id))
        .collect()
}
