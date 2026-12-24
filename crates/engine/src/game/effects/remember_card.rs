use crate::game::filter::{matches_target_filter, FilterContext};
use crate::game::game_object::ObjectIncarnationRefExt;
use crate::game::targeting::resolve_tracked_set_sentinel;
use crate::types::ability::{
    ChosenAttribute, Effect, EffectError, RememberRetention, ResolvedAbility, TargetFilter,
};
use crate::types::events::GameEvent;
use crate::types::game_state::GameState;
use crate::types::identifiers::{ObjectId, ObjectIncarnationRef};

/// CR 608.2c + CR 613.1f: `Effect::RememberCard` — record the card chosen by a
/// preceding selection (typically `ChooseFromZone`) onto the resolving ability's
/// SOURCE as `ChosenAttribute::Card`. The companion Layer-6 static grant ("[this]
/// has all activated and triggered abilities of the last chosen card" — Koh, the
/// Face Stealer) then reads it via `TargetFilter::ChosenCard`.
///
/// Composable building block: `ChooseFromZone` owns the choice UI / zone search
/// and publishes its pick to the resolution chain's tracked set; this effect is
/// the persistent writer. The `target` filter names the chosen object(s) — Koh
/// passes `TrackedSet { id: TrackedSetId(0) }`, the sentinel for "the most recent
/// tracked set", bound here via [`resolve_tracked_set_sentinel`].
///
/// "The last chosen card" is singular: with `RememberRetention::Replace`
/// exactly one `ChosenAttribute::Card` is stored, replacing any prior one
/// (replace-on-rechoose), so the grant always tracks the single latest choice.
/// `RememberRetention::Accumulate` keeps every record instead, for a linked
/// reader that names each object its paired ability affected (CR 607.1 — "the
/// Borg assimilated with this Saga"). Storing it in `chosen_attributes` means it is
/// cleared automatically when the source changes zones (CR 400.7), which is
/// exactly the lifetime Koh's grant requires.
pub fn resolve(
    state: &mut GameState,
    ability: &ResolvedAbility,
    _events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    let Effect::RememberCard { target, retention } = &ability.effect else {
        return Ok(());
    };
    // CR 400.7: a source that left and returned is a new object, so an ability
    // from its earlier existence must not write onto the new object's record.
    if !ability.source_is_current(state) {
        return Ok(());
    }

    // CR 608.2c: bind the `TrackedSetId(0)` sentinel to the resolution chain's
    // published pick (the cards chosen by the preceding `ChooseFromZone`).
    let resolved = resolve_tracked_set_sentinel(state, target.clone());
    let mut chosen: Vec<ObjectId> = if matches!(resolved, TargetFilter::ParentTarget) {
        // CR 608.2c + CR 607.1: "it" — the object the preceding instruction of
        // this ability affected (an `assimilate`d permanent), carried as the
        // resolving ability's object target.
        super::effect_object_targets(&resolved, &ability.targets)
    } else {
        let ctx = FilterContext::from_source(state, ability.source_id);
        // CR 607.2a: a pile filter's direct `ExiledBySource` membership reads the link store once for this scan, not per object.
        let pile = crate::game::filter::scan_linked_pile(state, &resolved, &ctx);
        let ctx = ctx.scoped_to(&pile);
        state
            .objects
            .keys()
            .copied()
            .filter(|&id| matches_target_filter(state, id, &resolved, &ctx))
            .collect()
    };
    // Deterministic order so a (degenerate) multi-pick records the most recent.
    chosen.sort_unstable_by_key(|id| id.0);

    let Some(&card_id) = chosen.last() else {
        // No card was chosen (e.g. an empty exile pool) — nothing to remember.
        return Ok(());
    };

    // CR 400.7: pin the chosen object's exact incarnation while it is still
    // live — a later object reusing this `ObjectId` after a zone change is a
    // new object and must not satisfy the reader. Captured before the mutable
    // source borrow below.
    let pin = ObjectIncarnationRef::from_object(&state.objects[&card_id]);

    if let Some(src) = state.objects.get_mut(&ability.source_id) {
        match retention {
            // Replace-on-rechoose (CR 608.2c "the last chosen card"): a fresh
            // choice supersedes the prior one.
            RememberRetention::Replace => src
                .chosen_attributes
                .retain(|a| !matches!(a, ChosenAttribute::Card(_))),
            // CR 607.1: the linked reader names every object recorded this way
            // (a copied chapter I assimilates two creatures; chapter III returns
            // both), so the record joins the earlier ones.
            RememberRetention::Accumulate => {}
        }
        // `chosen_attributes` is cleared on zone change.
        let record = ChosenAttribute::Card(pin);
        if !src.chosen_attributes.contains(&record) {
            src.chosen_attributes.push(record);
        }
    }

    // CR 613.1f: the companion static grant reads `ChosenAttribute::Card` at layer
    // evaluation, which may have already run this turn — re-run so the grant takes
    // effect immediately.
    crate::game::layers::mark_layers_full(state);
    Ok(())
}
