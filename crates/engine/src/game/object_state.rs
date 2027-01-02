//! Final authority for exact in-place object edits.

use crate::game::game_object::ObjectIncarnationRefExt;
use crate::game::game_object::{GameObject, PreparedState};
use crate::game::object_reads::Reader;
use crate::types::game_state::GameState;
use crate::types::identifiers::{ObjectId, ObjectIncarnationRef};
use crate::types::resolved_commands::{
    ResolvedObjectEdit, ResolvedObjectEditCommand, ResolvedObjectEditReplayInvariantError,
    ResolvedObjectStatus,
};

/// Constructs, applies, and journals one exact object-status transition.
///
/// Callers resolve replacements and all ordinary legality before this boundary.
/// A no-op status request is intentionally not journaled.
pub fn resolve_and_apply_object_edit(
    state: &mut GameState,
    object_id: ObjectId,
    status: ResolvedObjectStatus,
    new: bool,
) -> Result<bool, ResolvedObjectEditReplayInvariantError> {
    resolve_and_apply(state, object_id, |state, object| {
        ResolvedObjectEdit::Status {
            status,
            expected_old: status_value(state, object, status),
            new,
        }
    })
}

/// Constructs, applies, and journals the damage marked on one exact creature
/// (CR 120.3e), including a heal to zero (CR 120.6). A no-op is not journaled.
pub fn resolve_and_apply_marked_damage(
    state: &mut GameState,
    object_id: ObjectId,
    new: u32,
) -> Result<bool, ResolvedObjectEditReplayInvariantError> {
    resolve_and_apply(state, object_id, |_, object| {
        ResolvedObjectEdit::MarkedDamage {
            expected_old: object.damage_marked(Reader::Bookkeeping),
            new,
        }
    })
}

fn resolve_and_apply(
    state: &mut GameState,
    object_id: ObjectId,
    edit: impl FnOnce(&GameState, &GameObject) -> ResolvedObjectEdit,
) -> Result<bool, ResolvedObjectEditReplayInvariantError> {
    let object = state.objects.get(&object_id).ok_or(
        ResolvedObjectEditReplayInvariantError::UnknownObject(object_id),
    )?;
    let reference = ObjectIncarnationRef::from_object(object);
    let edit = edit(state, object);
    if edit.is_no_op() {
        return Ok(false);
    }

    let command = ResolvedObjectEditCommand {
        object: reference,
        edit,
        cause: state.current_or_begin_rules_execution_node(),
    };
    apply_resolved_object_edit(state, &command)?;
    state
        .resolved_rules_journal
        .record_object_edit(command)
        .expect("resolved object edit must have a live journal cause");
    Ok(true)
}

/// Applies one exact in-place object edit with no replacement, lookup, or
/// inference beyond validating the captured object incarnation and old value.
pub fn apply_resolved_object_edit(
    state: &mut GameState,
    command: &ResolvedObjectEditCommand,
) -> Result<(), ResolvedObjectEditReplayInvariantError> {
    let object = state.objects.get(&command.object.object_id).ok_or(
        ResolvedObjectEditReplayInvariantError::MissingObject(command.object),
    )?;
    let found_reference = ObjectIncarnationRef::from_object(object);
    if found_reference != command.object {
        return Err(ResolvedObjectEditReplayInvariantError::StaleObject {
            expected: command.object,
            found: found_reference,
        });
    }
    let object_id = command.object.object_id;

    match command.edit {
        ResolvedObjectEdit::Status {
            status,
            expected_old,
            new,
        } => {
            let found = status_value(state, object, status);
            if found != expected_old {
                return Err(
                    ResolvedObjectEditReplayInvariantError::StatusPreconditionMismatch {
                        status,
                        expected: expected_old,
                        found,
                    },
                );
            }
            match status {
                // CR 701.26a + CR 701.26b: A status transition is valid only from the
                // captured opposite tapped state; replay never silently re-taps or re-untaps.
                // CR 110.5 + CR 611.3a + CR 613.5: a tapped/untapped transition can
                // change continuous effects that read that status, so request a
                // guarded layer refresh when a live static reads it.
                ResolvedObjectStatus::Tapped => {
                    validated_mut(state, object_id).tapped = new;
                    crate::game::layers::mark_layers_full_if_dimension_read_live(
                        state,
                        crate::game::layers::LayerInvalidationDimension::TappedState,
                    );
                }
                // CR 701.43d: The per-turn exert record belongs to this exact current
                // object incarnation, never a same-id object that later re-entered.
                ResolvedObjectStatus::Exerted => {
                    if new {
                        state.exerted_this_turn.insert(object_id);
                    } else {
                        state.exerted_this_turn.remove(&object_id);
                    }
                }
                // CR 702.2b + CR 704.5h: the flag the next state-based action check reads.
                ResolvedObjectStatus::DealtDeathtouchDamage => {
                    validated_mut(state, object_id).dealt_deathtouch_damage = new;
                }
                // CR 723.3a: prepared is a designation, no characteristic a layer reads.
                ResolvedObjectStatus::Prepared => {
                    validated_mut(state, object_id).prepared = new.then_some(PreparedState);
                }
            }
        }
        // CR 120.3e + CR 120.6: marked damage moves only from the captured amount.
        ResolvedObjectEdit::MarkedDamage { expected_old, new } => {
            if object.damage_marked(Reader::Bookkeeping) != expected_old {
                return Err(
                    ResolvedObjectEditReplayInvariantError::MarkedDamagePreconditionMismatch {
                        expected: expected_old,
                        found: object.damage_marked(Reader::Bookkeeping),
                    },
                );
            }
            validated_mut(state, object_id).set_damage_marked(new);
        }
    }
    Ok(())
}

fn validated_mut(state: &mut GameState, object_id: ObjectId) -> &mut GameObject {
    state
        .objects
        .get_mut(&object_id)
        .expect("the validated object must remain present")
}

fn status_value(state: &GameState, object: &GameObject, status: ResolvedObjectStatus) -> bool {
    match status {
        ResolvedObjectStatus::Tapped => object.tapped,
        ResolvedObjectStatus::Exerted => state.exerted_this_turn.contains(&object.id),
        ResolvedObjectStatus::DealtDeathtouchDamage => object.dealt_deathtouch_damage,
        ResolvedObjectStatus::Prepared => object.prepared.is_some(),
    }
}
