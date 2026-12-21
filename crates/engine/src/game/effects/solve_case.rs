use crate::game::game_object::CaseState;
use crate::types::ability::{EffectError, EffectKind, ResolvedAbility};
use crate::types::events::GameEvent;
use crate::types::game_state::GameState;

/// CR 719.3b: mark the permanent solved independently of its copy effects.
pub fn resolve(
    state: &mut GameState,
    ability: &ResolvedAbility,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    let source_id = ability.source_id;
    // CR 400.7 + CR 702.26d: a returned or phased-out permanent cannot be marked.
    if let Some(obj) = ability
        .trigger_source
        .as_ref()
        .and_then(|source| source.source_mut_exact(state))
        .filter(|obj| obj.is_phased_in_permanent())
    {
        let case = obj.case_state.get_or_insert(CaseState {
            is_solved: false,
            solve_condition: None,
        });
        if !case.is_solved {
            case.is_solved = true;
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
