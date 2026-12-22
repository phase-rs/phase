use crate::types::ability::{EffectError, EffectKind, ResolvedAbility};
use crate::types::events::GameEvent;
use crate::types::game_state::{CardIdentityRules, GameState};

/// CR 719.3a: Resolve the "solve" action for the source Case.
pub fn resolve(
    state: &mut GameState,
    ability: &ResolvedAbility,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    let source_id = ability.source_id;
    // CR 400.7: a Case that left and came back is a new object; this trigger is not its own.
    let source_is_current =
        state.card_identity_rules == CardIdentityRules::Lost || ability.source_is_current(state);
    if let Some(obj) = state
        .objects
        .get_mut(&source_id)
        .filter(|_| source_is_current)
    {
        if let Some(cs) = &mut obj.case_state {
            // CR 719.3b: Solved is a designation a permanent can have. Once a
            // permanent becomes solved, it stays solved until it leaves the battlefield.
            if !cs.is_solved {
                cs.is_solved = true;
                // As for a Class level: everyone saw the trigger.
                obj.case_solved_public |= ability.source_incarnation.is_some() || !obj.face_down;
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
