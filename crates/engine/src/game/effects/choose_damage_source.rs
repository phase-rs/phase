use std::collections::HashSet;

use super::deal_damage::waiting_damage_sources;
use crate::game::filter::{damage_source_matches_filter, FilterContext};
use crate::game::game_object::ObjectIncarnationRefExt;
use crate::game::targeting;
use crate::types::ability::{Effect, EffectError, EffectKind, ResolvedAbility};
use crate::types::events::GameEvent;
use crate::types::game_state::{GameState, WaitingFor};
use crate::types::identifiers::{ObjectId, ObjectIncarnationRef};
use crate::types::zones::Zone;

/// CR 609.7a: Choose a source of damage. The engine offers permanents, stack
/// objects, command-zone objects, and the objects that an ability on the stack
/// will have deal damage. Objects referred to only by delayed triggers or by
/// effects waiting to apply are future work.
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

/// CR 609.7a + CR 609.7b: Enumerate the choices of a damage source (see
/// [`damage_source_choices`]) matching `source_filter`. Shared with
/// `create_damage_replacement::resolve`, which prompts the same choice for an
/// inline "a source of your choice" one-shot damage replacement.
pub(crate) fn damage_source_options(
    state: &GameState,
    ability: &ResolvedAbility,
    source_filter: &crate::types::ability::TargetFilter,
) -> Vec<ObjectId> {
    let ctx = FilterContext::from_source_with_controller(ability.source_id, ability.controller);
    damage_source_choices(state)
        .into_iter()
        .filter(|(_, source)| {
            damage_source_matches_filter(
                state,
                source.object_id,
                Some(source.incarnation),
                source_filter,
                &ctx,
            )
        })
        .map(|(option, _)| option)
        .collect()
}

/// CR 609.7a + CR 400.7: the one object that choosing `option` as a damage source names.
pub(crate) fn damage_source_reference(
    state: &GameState,
    option: ObjectId,
) -> Option<ObjectIncarnationRef> {
    damage_source_choices(state)
        .into_iter()
        .find_map(|(offered, source)| (offered == option).then_some(source))
}

/// CR 609.7a + CR 400.7: the object the player chose as the damage source of the effect
/// being created.
pub(crate) fn chosen_damage_source_reference(state: &GameState) -> Option<ObjectIncarnationRef> {
    let chosen = state.last_chosen_damage_source.as_ref()?;
    chosen
        .source_incarnation
        .map(|incarnation| ObjectIncarnationRef::of(chosen.source_id, incarnation))
        .or_else(|| damage_source_reference(state, chosen.source_id))
}

/// CR 609.7a: every object that may be chosen as a damage source, once each, with the id
/// that stands for it in the choice. A card or token players can see goes by its own id. The
/// object that an ability on the stack will have deal damage may be chosen "even if that
/// object is no longer in the zone it used to be in": a departed one goes by the id of that
/// ability, since any card it became is a new object (CR 400.7) that may even have another
/// name, like a dead Clone's.
fn damage_source_choices(state: &GameState) -> Vec<(ObjectId, ObjectIncarnationRef)> {
    let present = [Zone::Battlefield, Zone::Stack]
        .into_iter()
        .flat_map(|zone| targeting::zone_object_ids(state, zone))
        .chain(state.command_zone.iter().copied())
        .filter_map(|id| state.objects.get(&id))
        .map(|object| (object.id, ObjectIncarnationRef::from_object(object)));
    let referred_to = state.stack.iter().rev().flat_map(|entry| {
        waiting_damage_sources(state, entry)
            .into_iter()
            .map(|source| {
                let is_shown = state.objects.get(&source.object_id).is_some_and(|object| {
                    object.zone.is_public() && ObjectIncarnationRef::from_object(object) == source
                });
                let option = if is_shown { source.object_id } else { entry.id };
                (option, source)
            })
    });
    let mut listed = HashSet::new();
    let mut offered = HashSet::new();
    present
        .chain(referred_to)
        .filter(|(_, source)| listed.insert(*source))
        // An ability stands for one departed source: the first that its text names.
        .filter(|(option, _)| offered.insert(*option))
        .collect()
}

/// CR 400.7: the sources `options` offers through an ability on the stack, by option.
pub(crate) fn departed_damage_source_options(
    state: &GameState,
    options: &[ObjectId],
) -> Vec<(ObjectId, ObjectIncarnationRef)> {
    damage_source_choices(state)
        .into_iter()
        .filter(|(option, source)| *option != source.object_id && options.contains(option))
        .collect()
}
