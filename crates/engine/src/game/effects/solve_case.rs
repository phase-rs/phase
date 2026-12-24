use crate::game::game_object::CaseState;
use crate::types::ability::{EffectError, EffectKind, ResolvedAbility};
use crate::types::events::GameEvent;
use crate::types::game_state::{CopiedCardData, GameState};

/// CR 719.3a + CR 719.3b: mark the permanent solved independently of its copy effects.
pub fn resolve(
    state: &mut GameState,
    ability: &ResolvedAbility,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    let source_id = ability.source_id;
    // CR 400.7 + CR 702.26d: a returned or phased-out permanent cannot be marked.
    let source = match state.copied_card_data {
        CopiedCardData::BroughtByAbility => ability
            .trigger_source
            .as_ref()
            .and_then(|source| source.source_mut_exact(state))
            .filter(|obj| obj.is_phased_in_permanent()),
        // An older recording marked whichever Case had the id by then.
        CopiedCardData::HeldByPermanent => state
            .objects
            .get_mut(&source_id)
            .filter(|obj| obj.case_state.is_some()),
    };
    if let Some(obj) = source {
        let case = obj.case_state.get_or_insert(CaseState {
            is_solved: false,
            solve_condition: None,
        });
        if !case.is_solved {
            case.is_solved = true;
            // As for a Class level: everyone saw the trigger.
            obj.case_solved_public |= ability.source_incarnation.is_some() || !obj.face_down;
            events.push(GameEvent::CaseSolved {
                object_id: source_id,
            });
            crate::game::layers::mark_layers_full(state);
        }
    }

    events.push(GameEvent::EffectResolved {
        kind: EffectKind::SolveCase,
        source_id: ability.source_id,
        subject: None,
    });

    Ok(())
}
