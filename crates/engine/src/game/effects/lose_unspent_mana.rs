use crate::game::effects::life;
use crate::game::replacement::{replacement_choice_waiting_for, ReplacementResult};
use crate::game::turns::{self, EmptyManaPoolApplyOutcome};
use crate::types::ability::{Effect, EffectError, EffectKind, ResolvedAbility};
use crate::types::events::GameEvent;
use crate::types::game_state::GameState;
use crate::types::proposed_event::ManaLossCause;

/// CR 106.4 + CR 608.2c: `target` loses all unspent mana. The loss is the same
/// proposed event a step end uses, so statics that replace the loss (Horizon
/// Stone) or attach life loss to it (Yurlok of Scorch Thrash) apply to it.
pub fn resolve(
    state: &mut GameState,
    ability: &ResolvedAbility,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    let Effect::LoseUnspentMana { target } = &ability.effect else {
        return Err(EffectError::MissingParam(
            "expected LoseUnspentMana".to_string(),
        ));
    };

    // CR 608.2b: a declared player whose target was illegal loses nothing.
    // CR 800.4a: neither does a player who has left the game.
    let Some(player) = life::resolve_life_loss_target(state, ability, Some(target))
        .filter(|&player| crate::game::players::is_alive(state, player))
    else {
        return Ok(());
    };

    let has_unspent_mana = state
        .players
        .iter()
        .any(|candidate| candidate.id == player && !candidate.mana_pool.is_empty());
    if has_unspent_mana {
        match turns::propose_unspent_mana_loss(state, player, ManaLossCause::Effect, events) {
            ReplacementResult::Execute(event) => {
                // The attached life loss paused; its resume finishes this instruction.
                if turns::apply_empty_mana_pool_event(state, event, events)
                    == EmptyManaPoolApplyOutcome::Deferred
                {
                    return Ok(());
                }
            }
            // CR 616.1: the player losing the mana picks which replacement applies.
            // The `EmptyManaPool` resume arm in `engine_replacement` applies the event.
            ReplacementResult::NeedsChoice(chooser) => {
                state.set_waiting_for(replacement_choice_waiting_for(chooser, state));
                return Ok(());
            }
            ReplacementResult::Prevented => state.pending_step_end_mana_handlers.clear(),
        }
    }

    events.push(GameEvent::EffectResolved {
        kind: EffectKind::LoseUnspentMana,
        source_id: ability.source_id,
        subject: None,
    });

    Ok(())
}
