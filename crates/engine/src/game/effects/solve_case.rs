use crate::types::ability::{EffectError, EffectKind, ResolvedAbility};
use crate::types::events::GameEvent;
use crate::types::game_state::GameState;
use crate::types::zones::Zone;

/// CR 719.3a: Resolve the "solve" action for the source Case.
pub fn resolve(
    state: &mut GameState,
    ability: &ResolvedAbility,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    let source_id = ability.source_id;
    if let Some(obj) = state.objects.get_mut(&source_id) {
        if let Some(cs) = &mut obj.case_state {
            // CR 719.3b: Solved is a designation a permanent can have. Once a
            // permanent becomes solved, it stays solved until it leaves the battlefield.
            if !cs.is_solved {
                cs.is_solved = true;
                obj.case_solved_public = (obj.zone == Zone::Battlefield).then_some(!obj.face_down);
                events.push(GameEvent::CaseSolved {
                    object_id: source_id,
                });
                crate::game::layers::mark_layers_full(state);
            }
        }
    }

    events.push(GameEvent::EffectResolved {
        kind: EffectKind::SolveCase,
        source_id: ability.source_id,
        subject: None,
    });

    Ok(())
}
