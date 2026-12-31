use crate::types::ability::{EffectError, ResolvedAbility, TargetFilter};
use crate::types::events::GameEvent;
use crate::types::game_state::GameState;

/// CR 726: Become the monarch.
///
/// CR 726.3: Only one player can be the monarch at a time. As a player becomes
/// the monarch, the current monarch ceases to be the monarch.
///
/// `target` is the CR 109.5 subject printed on the clause, resolved through
/// [`super::resolve_player_for_context_ref`] — the same single authority
/// `Effect::Draw`, `Effect::Mill` and every other "target player does X" effect
/// uses. A context-ref filter (`Controller`, "you become the monarch") answers
/// the controller; a real target filter ("target opponent becomes the monarch"
/// — M'Baku, Jabari Chieftain; Garland, Royal Kidnapper; Jared Carthalion, True
/// Heir; Éomer, King of Rohan; Denethor, Stone Seer) reads the player chosen
/// into `ability.targets` at announcement (CR 115.1).
///
/// Before the subject axis existed this read `ability.controller`
/// unconditionally, so every targeted printing crowned its own controller — the
/// one player those clauses exist to deny.
pub fn resolve(
    state: &mut GameState,
    ability: &ResolvedAbility,
    target: &TargetFilter,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    // CR 726.1: The monarch is a designation a player can have.
    let Some(player_id) = super::resolve_player_for_context_ref(state, ability, target) else {
        return Ok(());
    };
    // CR 726.4: only a "player still in the game" can become the monarch. The
    // resolved player can have left: "its controller" is last known information.
    if !crate::game::players::is_alive(state, player_id) {
        return Ok(());
    }
    // Custodi Lich ruling (2016-08-23): abilities that trigger whenever you
    // "become the monarch" trigger only if you aren't already the monarch, so a
    // player who already has the designation (CR 726.1) does not become the
    // monarch again.
    if state.monarch == Some(player_id) {
        return Ok(());
    }
    state.monarch = Some(player_id);
    // CR 611.3a + CR 726.5: a crowning can flip live monarch-reading statics
    // (designation-anchored control, IsMonarch/NoMonarch gates) — escalate to
    // a full re-evaluation iff any such static is live (rare-event only: this
    // runs once per crowning, never per frame or per pass).
    crate::game::layers::mark_layers_full_if_dimension_read_live(
        state,
        crate::game::layers::LayerInvalidationDimension::Monarch,
    );
    events.push(GameEvent::MonarchChanged { player_id });
    Ok(())
}
