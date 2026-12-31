use super::deal_damage::damage_context_from_ability;
use crate::game::filter::{damage_source_matches_filter, FilterContext};
use crate::game::game_object::ObjectIncarnationRefExt;
use crate::game::targeting;
use crate::types::ability::{Effect, EffectError, EffectKind, ResolvedAbility};
use crate::types::events::GameEvent;
use crate::types::game_state::{GameState, StackEntry, WaitingFor};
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

/// CR 609.7a + CR 400.7: the one object that choosing `option` as a damage source names. An
/// ability on the stack stands for its departed source, also for one that no option lists
/// because it has ceased to exist.
pub(crate) fn damage_source_reference(
    state: &GameState,
    option: ObjectId,
) -> Option<ObjectIncarnationRef> {
    damage_source_choices(state)
        .into_iter()
        .find_map(|(offered, source)| (offered == option).then_some(source))
        .or_else(|| {
            let entry = state.stack.iter().find(|entry| entry.id == option)?;
            departed_source(state, entry)
        })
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
/// that stands for it in the choice. A card in one of the zones offered, and the departed
/// source of an ability on the stack ("even if that object is no longer in the zone it used
/// to be in"), go by their own id. CR 400.7: a card that left and came back is a new object
/// with the id of the old one, so where that id is taken the departed source goes by the id
/// of its ability on the stack. A token that has ceased to exist is left out: the choice
/// shows each option as an object, and there is none to show.
fn damage_source_choices(state: &GameState) -> Vec<(ObjectId, ObjectIncarnationRef)> {
    let present = [Zone::Battlefield, Zone::Stack]
        .into_iter()
        .flat_map(|zone| targeting::zone_object_ids(state, zone))
        .chain(state.command_zone.iter().copied())
        .filter_map(|id| state.objects.get(&id))
        .map(|object| (object.id, ObjectIncarnationRef::from_object(object)));
    let departed = state.stack.iter().rev().filter_map(|entry| {
        let source = departed_source(state, entry)?;
        state
            .objects
            .contains_key(&source.object_id)
            .then_some((entry.id, source))
    });
    let mut choices: Vec<(ObjectId, ObjectIncarnationRef)> = Vec::new();
    for (option, source) in present.chain(departed) {
        if choices.iter().any(|(_, listed)| *listed == source) {
            continue;
        }
        let id_is_taken = choices.iter().any(|(taken, _)| *taken == source.object_id);
        choices.push((
            if id_is_taken {
                option
            } else {
                source.object_id
            },
            source,
        ));
    }
    choices
}

/// CR 113.7a + CR 400.7: the source of `entry`'s ability, as the incarnation that will deal
/// the ability's damage, once that object is gone.
fn departed_source(state: &GameState, entry: &StackEntry) -> Option<ObjectIncarnationRef> {
    let context = damage_context_from_ability(state, entry.ability()?);
    let source = ObjectIncarnationRef::of(context.source_id, context.source_incarnation?);
    let live = state
        .objects
        .get(&source.object_id)
        .is_some_and(|object| object.incarnation == source.incarnation);
    (!live).then_some(source)
}
