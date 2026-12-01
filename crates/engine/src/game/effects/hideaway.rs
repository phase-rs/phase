//! Hideaway conceal step (CR 702.75a).
//!
//! The chosen card has just been exiled (face up) by the preceding `Effect::Dig`
//! step of a Hideaway ETB ability (`database/hideaway.rs`); the `DigChoice`
//! resolution bound that card onto this sub-ability's targets. This resolver
//! finishes CR 702.75a's exile clause by:
//!
//! - turning the exiled card **face down** (CR 406.3 — a card exiled face down
//!   can't be examined by any player except where an instruction allows it), and
//! - **linking it to the source** in the persistent `exile_links` pool
//!   (CR 607.2a / CR 406.6) so the card's companion "you may play the exiled
//!   card …" ability (`TargetFilter::ExiledBySource`) can later play it, and so
//!   `visibility.rs` lets the link's live rule and its CR 406.3 latch of every
//!   player once admitted look at the card.
//!
//! This is a continuation step, never announced as a targeted effect: its target
//! is `TargetFilter::ParentTarget`, inherited from the `Dig` continuation — or
//! the just-published set sentinel after a look-then-exile-all `ExileTop`
//! rewrite, which publishes a set but binds no targets.

use crate::game::effects::grant_permission;
use crate::game::targeting::resolved_object_ids_for_filter;
use crate::types::ability::{Effect, EffectError, EffectKind, ResolvedAbility};
use crate::types::events::GameEvent;
use crate::types::game_state::{GameState, LookGrant};
use crate::types::zones::Zone;

/// CR 702.75a: Conceal the just-exiled card — turn it face down and link it to
/// the Hideaway source.
pub fn resolve(
    state: &mut GameState,
    ability: &ResolvedAbility,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    let Effect::HideawayConceal { target, grantee } = &ability.effect else {
        return Err(EffectError::MissingParam("HideawayConceal".to_string()));
    };

    for obj_id in resolved_object_ids_for_filter(state, ability, target) {
        // CR 406.3: only a card actually in exile (placed there by the preceding
        // Dig) is concealed; guard against a card that left exile via a
        // replacement before this step resolves. A single mutable lookup serves
        // both the zone guard and the face-down flip; the borrow ends before the
        // exile-link push below re-borrows `state`.
        match state.objects.get_mut(&obj_id) {
            Some(obj) if obj.zone == Zone::Exile => obj.face_down = true,
            _ => continue,
        }
        // CR 406.3 + CR 608.2c: the player admitted to look. With no grantee
        // the source's controller may (CR 702.75a); otherwise whoever the
        // grantee names — usually the controller, but a subject-performed
        // exile (Vulcan Mind-Meld) admits its exiler. A grantee that names no
        // player records no look link for the card.
        let (grant, looker) = match grantee {
            Some(grantee) => {
                match grant_permission::resolve_grantee(state, ability, *grantee, obj_id) {
                    Some(player) => (LookGrant::Player { player }, player),
                    None => continue,
                }
            }
            None => (LookGrant::SourceController, ability.controller),
        };
        crate::game::exile_links::push_look_link(state, obj_id, ability.source_id, grant, looker);
    }

    events.push(GameEvent::EffectResolved {
        kind: EffectKind::HideawayConceal,
        source_id: ability.source_id,
        subject: None,
    });
    Ok(())
}
