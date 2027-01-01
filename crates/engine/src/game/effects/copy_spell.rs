use crate::game::ability_utils::build_resolved_from_def;
use crate::game::filter::{matches_target_filter, FilterContext};
use crate::game::game_object::GameObject;
use crate::game::game_object::ObjectIncarnationRefExt;
use crate::game::object_reads::Reader;
use crate::game::targeting::{TriggeringActivation, TriggeringObservedAbility, TriggeringSpell};
use crate::types::ability::{
    AbilityDefinition, AbilityKind, ContinuousModification, ControllerRef, CopyRetargetPermission,
    CopyTargetReferent, Effect, EffectError, EffectKind, ResolvedAbility, TargetFilter, TargetRef,
};
use crate::types::events::GameEvent;
use crate::types::game_state::{
    CastingVariant, DepartedStackSpell, GameState, StackEntry, StackEntryKind, StagedSpellCopy,
};
use crate::types::identifiers::{CardId, ObjectId, TrackedSetId};
use crate::types::player::PlayerId;
use crate::types::statics::StaticMode;
use crate::types::zones::Zone;

/// CR 707.10: Copy a spell or ability by putting a copy onto the stack with the
/// same characteristics and choices.
/// CR 707.10c: Some copy effects let the controller choose new targets before
/// the copy is put onto the stack.
pub fn resolve(
    state: &mut GameState,
    ability: &ResolvedAbility,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    if copies_exiled_target_to_cast(ability) {
        let card = match ability.live_object_targets(state).as_slice() {
            [TargetRef::Object(card)] => state.objects.get(card).map(|card| (card.id, card.zone)),
            _ => None,
        };
        let controller = resolve_copy_controller(state, ability);
        match card {
            // CR 707.10: a spell or ability is copied on the stack.
            Some((_, Zone::Stack)) => {}
            // CR 800.4d: no copy is created for a player who has left the game.
            Some((card, Zone::Exile)) if crate::game::players::is_alive(state, controller) => {
                return copy_exiled_card(state, ability, card, events);
            }
            // CR 608.2c: no card was exiled, or it is elsewhere, so there is nothing to copy.
            _ => {
                emit_copy_resolved(ability.source_id, events);
                return Ok(());
            }
        }
    }
    if let Some(card) = card_copied_to_be_cast(state, ability) {
        return copy_exiled_card(state, ability, card, events);
    }
    let copy = if matches!(
        ability.effect,
        Effect::CopySpell {
            retarget: CopyRetargetPermission::RetargetEachCopyToIterationMember,
            ..
        }
    ) {
        prepare_iteration_copy(state, ability)?
    } else {
        prepare(state, ability, None)?
    };
    let Some(copy) = copy else {
        emit_copy_resolved(ability.source_id, events);
        return Ok(());
    };
    state.next_object_id += 1;
    let copy_id = copy.entry.id;
    let controller = copy.entry.controller;
    let copied_spell = spell_copied_event(&copy);
    publish(state, copy, events);
    if let Some(event) = &copied_spell {
        collect_spell_copied(state, events, event);
    }

    // CR 707.10c / CR 115.1: arm retarget selection only when the copy effect
    // explicitly granted "you may choose new targets". Otherwise the copy keeps
    // the original spell's declared targets and resolution proceeds without a
    // player choice. The walk discovers the declared positions in the copied
    // ability chain or keyword payload.
    if may_retarget(ability)
        && super::copy_choice::open_copy_retarget_walk(
            state,
            controller,
            copy_id,
            EffectKind::CopySpell,
            copy_id,
        )
    {
        // EffectResolved deferred until after retarget choice completes.
        return Ok(());
    }
    // CR 707.10d + CR 707.10e: A fixed target is final when the copy is published.
    emit_copy_targeting_events(state, copy_id, events);
    emit_copy_resolved(ability.source_id, events);
    drain_spell_copied_observer_triggers(state, events, copied_spell.is_some());
    Ok(())
}

/// CR 707.12: whether `copy` is "copy it" and `next` is "You may cast the copy.", for its costs,
/// during the same resolution (Kaervek, the Punisher; Demilich). "It" is the ability's target,
/// which an earlier instruction exiled.
pub(crate) fn pays_to_cast_copy_of_target(copy: &Effect, next: &Effect) -> bool {
    matches!(
        copy,
        Effect::CopySpell {
            target: TargetFilter::ParentTarget,
            additional_modifications,
            ..
        } if additional_modifications.is_empty()
    ) && casts_the_copy(next)
        && matches!(
            next,
            Effect::CastFromZone {
                without_paying_mana_cost: false,
                ..
            }
        )
}

/// [`pays_to_cast_copy_of_target`] for a resolving instruction and the one after it.
pub(crate) fn copies_exiled_target_to_cast(ability: &ResolvedAbility) -> bool {
    ability
        .sub_ability
        .as_deref()
        .is_some_and(|next| pays_to_cast_copy_of_target(&ability.effect, &next.effect))
}

/// CR 608.2g: whether an instruction that follows a copy casts that copy during the resolution.
fn casts_the_copy(next: &Effect) -> bool {
    matches!(
        next,
        Effect::CastFromZone {
            target: TargetFilter::ParentTarget,
            driver,
            ..
        } if driver.is_during_resolution()
    )
}

/// CR 707.12: the exiled card that an instruction copies for its controller to cast the copy
/// ("You may copy the exiled card. If you do, you may cast the copy …", Spellbinder, Isochron
/// Scepter). The card that the ability itself exiled ("copy it") is found by [`resolve`]
/// ([`copies_exiled_target_to_cast`]). Such a copy is a copy of a card, not of a spell: it is
/// created in exile, where the card is, and becomes a spell only if the next instruction casts it.
///
/// `None` keeps the CR 707.10 route, which puts the copy onto the stack: a spell or ability
/// on the stack is copied there, and so is a card whose copy the next instruction does not
/// bind (Eye of the Storm, whose cast doesn't parse), one copied with exceptions, which no such
/// card prints, or one that the parser doesn't bind to the source's exile (Reversal of
/// Fortune, Arcane Savant, Niv-Mizzet's Diary). "Copy each card exiled with …. You may cast any
/// number of the copies" is one `CastCopyOfCard` ([`copy_linked_exiled_cards`]).
fn card_copied_to_be_cast(state: &GameState, ability: &ResolvedAbility) -> Option<ObjectId> {
    let Effect::CopySpell {
        target,
        additional_modifications,
        ..
    } = &ability.effect
    else {
        return None;
    };
    let next_casts_the_copy = ability
        .sub_ability
        .as_deref()
        .is_some_and(|next| casts_the_copy(&next.effect));
    // CR 400.7: the stale-referent guard of `prepare` owns a delayed copy whose card moved on.
    // CR 800.4d: its departed-player guard owns a copy for a player who has left the game, which
    // isn't created in any zone.
    if !next_casts_the_copy
        || !additional_modifications.is_empty()
        || ability.pinned_object_targets_all_stale(state)
        || !crate::game::players::is_alive(state, resolve_copy_controller(state, ability))
    {
        return None;
    }
    target
        .references_exiled_by_source()
        .then(|| linked_exiled_cards(state, ability, target).first().copied())
        .flatten()
}

/// CR 707.12: carry out "copy the exiled card" for a copy that the next instruction casts.
fn copy_exiled_card(
    state: &mut GameState,
    ability: &ResolvedAbility,
    card: ObjectId,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    let controller = resolve_copy_controller(state, ability);
    create_copy_in_exile(state, ability.source_id, card, controller, events).map(drop)
}

/// CR 707.12: create the copy of `card` in exile. Nothing is copied on the stack, so no
/// `StackPushed` or `SpellCopied` is emitted: "whenever you cast or copy" abilities see the
/// cast alone. The completion event names the copy. A copy that isn't cast ceases to exist as
/// a state-based action (CR 704.5e). "This spell can't be copied" doesn't stop it: that
/// ability functions on the stack (CR 113.6g).
fn create_copy_in_exile(
    state: &mut GameState,
    source_id: ObjectId,
    card: ObjectId,
    controller: PlayerId,
    events: &mut Vec<GameEvent>,
) -> Result<ObjectId, EffectError> {
    let copy = super::cast_copy_of_card::synthesize_card_copy_for_cast(state, card, controller)
        .map_err(EffectError::InvalidParam)?;
    events.push(GameEvent::EffectResolved {
        kind: EffectKind::CopySpell,
        source_id,
        subject: state.capture_event_object_snapshot(copy).map(Box::new),
    });
    Ok(copy)
}

/// CR 707.12 + CR 607.2a: copy each card exiled with the source ("Copy each card exiled with
/// …. You may cast any number of the copies", Arcane Bombardment, Wizard's Spellbook), in the
/// order in which they were exiled.
pub(super) fn copy_linked_exiled_cards(
    state: &mut GameState,
    ability: &ResolvedAbility,
    target: &TargetFilter,
    events: &mut Vec<GameEvent>,
) -> Result<Vec<ObjectId>, EffectError> {
    let cards = linked_exiled_cards(state, ability, target);
    if cards.is_empty() {
        emit_copy_resolved(ability.source_id, events);
    }
    cards
        .into_iter()
        .map(|card| {
            create_copy_in_exile(state, ability.source_id, card, ability.controller, events)
        })
        .collect()
}

/// Whether an instruction to copy each linked card found none ([`copy_linked_exiled_cards`]):
/// its two completions follow each other, and no copy is named.
pub(crate) fn copied_no_linked_card(events: &[GameEvent]) -> bool {
    events.windows(2).any(|pair| {
        matches!(
            pair,
            [
                GameEvent::EffectResolved {
                    kind: EffectKind::CopySpell,
                    source_id: copied,
                    subject: None,
                },
                GameEvent::EffectResolved {
                    kind: EffectKind::CastCopyOfCard,
                    source_id: cast,
                    ..
                },
            ] if copied == cast
        )
    })
}

/// CR 707.12: the copies of cards that an instruction created in exile, from the completion
/// events that name them. No other `CopySpell` completion has a subject.
pub(crate) fn exiled_card_copies(events: &[GameEvent]) -> impl Iterator<Item = ObjectId> + '_ {
    events.iter().filter_map(|event| match event {
        GameEvent::EffectResolved {
            kind: EffectKind::CopySpell,
            subject: Some(copy),
            ..
        } => Some(copy.identity.object_id),
        _ => None,
    })
}

pub(super) fn specified_copy_is_infeasible(
    state: &GameState,
    ability: &ResolvedAbility,
    pending: Option<&StackEntry>,
) -> bool {
    ability.effect.specified_copy_target().is_some()
        && !matches!(prepare(state, ability, pending), Ok(Some(_)))
}

fn prepare(
    state: &GameState,
    ability: &ResolvedAbility,
    pending: Option<&StackEntry>,
) -> Result<Option<StagedSpellCopy>, EffectError> {
    let context =
        pending.map(|entry| crate::game::targeting::StackTriggerContext::for_entry(state, entry));
    let event = crate::game::targeting::bound_or_current_trigger_event(state, context);
    let Some(mut copy) = stage_copy(state, ability, event)? else {
        return Ok(None);
    };
    if let Some(referent) = ability.effect.specified_copy_target() {
        // CR 400.7: Require the original battlefield incarnation.
        let required = match referent {
            CopyTargetReferent::SourcePermanent => ability
                .trigger_source
                .as_ref()
                .filter(|source| {
                    source.identity.expected_zone == Zone::Battlefield
                        && source.source_read(state).is_exact_live()
                })
                .map(|source| source.identity.reference.object_id),
            CopyTargetReferent::LastCreated => {
                match created_destinations(state, ability).as_slice() {
                    [id] => Some(*id),
                    _ => None,
                }
            }
        };
        let Some(required) = required else {
            return Ok(None);
        };
        let Some(view) = specified_copy_preview(state, &copy) else {
            return Ok(None);
        };
        let Some(assigned) = specified_assignment(&view, &copy.entry, required)? else {
            return Ok(None);
        };
        *copy.entry.ability_mut().expect("validated copy ability") = assigned;
    }
    Ok(Some(copy))
}

// CR 400.7: Only live members of this creation can receive the copy.
fn created_destinations(state: &GameState, ability: &ResolvedAbility) -> Vec<ObjectId> {
    let Some(result) = ability.context.forwarded_result_context.as_deref() else {
        return Vec::new();
    };
    result
        .object_incarnations
        .iter()
        .filter(|pin| {
            result.targets.contains(&TargetRef::Object(pin.object_id))
                && pin.is_current(state)
                && state
                    .objects
                    .get(&pin.object_id)
                    .is_some_and(|obj| obj.zone == Zone::Battlefield)
        })
        .map(|pin| pin.object_id)
        .collect()
}

// CR 707.10e: The choice is among legal assignments, including added tokens.
pub(super) fn created_copy_candidates(
    state: &GameState,
    ability: &ResolvedAbility,
    event: Option<&GameEvent>,
) -> Result<Vec<ObjectId>, EffectError> {
    let Some(copy) = stage_copy(state, ability, event)? else {
        return Ok(Vec::new());
    };
    let Some(view) = specified_copy_preview(state, &copy) else {
        return Ok(Vec::new());
    };
    let mut legal = Vec::new();
    for id in created_destinations(state, ability) {
        if specified_assignment(&view, &copy.entry, id)?.is_some() {
            legal.push(id);
        }
    }
    Ok(legal)
}

// CR 707.10e: Check every destination against the same prospective copy.
fn specified_copy_preview(state: &GameState, copy: &StagedSpellCopy) -> Option<GameState> {
    let candidate = copy.object.as_deref()?;
    let mut view = state.clone();
    view.objects.insert(copy.entry.id, candidate.clone());
    view.stack.push_back(copy.entry.clone());
    crate::game::layers::refresh_spell_copy_preview(&mut view, copy.entry.id);
    Some(view)
}

fn specified_assignment(
    view: &GameState,
    entry: &StackEntry,
    required: ObjectId,
) -> Result<Option<ResolvedAbility>, EffectError> {
    match crate::game::engine::mandatory_object_assignment(view, entry, required) {
        Ok(assigned) => Ok(Some(assigned)),
        Err(crate::game::engine::EngineError::InvalidAction(_)) => Ok(None),
        Err(error) => Err(EffectError::InvalidParam(error.to_string())),
    }
}

fn stage_copy(
    state: &GameState,
    ability: &ResolvedAbility,
    event: Option<&GameEvent>,
) -> Result<Option<StagedSpellCopy>, EffectError> {
    let Some(source) = staging_source(state, ability, event)? else {
        return Ok(None);
    };
    prepare_from_source(state, ability, *source, None)
}

fn staging_source(
    state: &GameState,
    ability: &ResolvedAbility,
    event: Option<&GameEvent>,
) -> Result<Option<Box<CopySource>>, EffectError> {
    // CR 400.7: a pin identifies an object incarnation. When all pinned
    // object targets are stale, there is no copy to stage. This includes
    // keyed incarnation pins and positional pins on declared targets.
    // CR 603.7c: a delayed copy does not affect a referent that became a new object.
    // Check before source lookup so a stale target is not reported as a missing source.
    if ability.pinned_object_targets_all_stale(state) {
        return Ok(None);
    }

    // CR 707.10 / CR 702.153a (Casualty): resolve which stack entry to copy.
    // The helper handles explicit object targets (Twincast / Gogo), SelfRef
    // (Casualty triggers whose intermediate stack pushes would make stack.last()
    // wrong), and untargeted fallback (top of stack).
    // CR 608.2h: Only the cast event identifies the spell, even after it leaves.
    let source = if ability.effect.specified_copy_target().is_some() {
        let Some(spell) = event
            .and_then(|event| crate::game::targeting::triggering_spell_for_event(state, event))
        else {
            return Ok(None);
        };
        copy_source_from_triggering_spell(spell)
    } else {
        copy_source_entry(state, ability)
    };
    match source {
        CopySourceLookup::Source(source) => Ok(Some(source)),
        CopySourceLookup::Gone => Ok(None),
        CopySourceLookup::Absent => Err(EffectError::MissingParam(
            "No spell or ability on stack to copy".to_string(),
        )),
    }
}

/// CR 707.10d: The copy for the creature the repeat loop bound. The caller
/// owns the state, so a departed original is read in place, not from a clone.
fn prepare_iteration_copy(
    state: &mut GameState,
    ability: &ResolvedAbility,
) -> Result<Option<StagedSpellCopy>, EffectError> {
    let Some(mut top_entry) = staging_source(state, ability, state.current_trigger_event.as_ref())?
    else {
        return Ok(None);
    };
    // CR 707.10d + CR 115.7f: Install the original's assignment, including
    // its shares, before rebinding source and controller on the copy.
    let Some(member) =
        ability
            .live_object_targets(state)
            .into_iter()
            .find_map(|target| match target {
                TargetRef::Object(id) => Some(id),
                TargetRef::Player(_) => None,
            })
    else {
        return Ok(None);
    };
    let assigned =
        crate::game::targeting::with_triggering_spell_entry_in_place(state, |view, entry| {
            specified_assignment(view, entry, member)
        })
        .transpose()?
        .flatten();
    let (Some(assigned), Some(copied)) = (assigned, top_entry.entry.ability_mut()) else {
        return Ok(None);
    };
    *copied = assigned;
    prepare_from_source(state, ability, *top_entry, None)
}

pub(super) fn prepare_batch_copy(
    state: &mut GameState,
    ability: &ResolvedAbility,
    spell: ObjectId,
    sources: &mut Vec<DepartedStackSpell>,
) -> Result<Option<StagedSpellCopy>, EffectError> {
    if ability.pinned_object_targets_all_stale(state) {
        return Ok(None);
    }
    let source = if let Some(entry) = state.stack.iter().find(|entry| entry.id == spell) {
        CopySource::on_stack(entry.clone())
    } else if let Some(snapshot) = DepartedStackSpell::find_source(sources, spell) {
        CopySource {
            entry: snapshot.entry.clone(),
            departed_object: Some(snapshot.object.clone()),
        }
    } else {
        return Ok(None);
    };
    let copy = prepare_from_source(state, ability, source, Some(sources))?;
    if copy.is_some() {
        state.next_object_id += 1;
    }
    Ok(copy)
}

fn prepare_from_source(
    state: &GameState,
    ability: &ResolvedAbility,
    top_entry: CopySource,
    batch_sources: Option<&mut Vec<DepartedStackSpell>>,
) -> Result<Option<StagedSpellCopy>, EffectError> {
    // CR 608.2h: once the copy source has departed the stack, its object is the
    // departed record's — never a live object that merely reuses the same
    // storage id (a later recast).
    // CR 707.10 + CR 707.2: a live spell another effect made a copy is copied with
    // those values. A departed one had them materialized when it was recorded.
    let live_as_copy: Option<GameObject> = top_entry
        .departed_object
        .is_none()
        .then(|| state.objects.get(&top_entry.entry.id))
        .flatten()
        .filter(|object| object.layer1_copy_effect.is_some())
        .map(|object| {
            let mut object = object.clone();
            materialize_spell_copy_values(state, &mut object);
            object
        });
    let source_object: Option<&GameObject> = top_entry
        .departed_object
        .as_deref()
        .or(live_as_copy.as_ref())
        .or_else(|| state.objects.get(&top_entry.entry.id));

    if stack_entry_cant_be_copied(state, &top_entry.entry, source_object) {
        return Ok(None);
    }

    // CR 707.10: The player under whose control the copy is put on the stack.
    // Twincast/Gogo: the effect's controller. Chain cycle ("that player may
    // copy this spell"): the targeted player. CR 702.144a (Demonstrate): the
    // `copier` override routes the copy to a player relative to the controller.
    let copy_controller = resolve_copy_controller(state, ability);
    // CR 800.4b + CR 800.4d: nothing is put onto the stack under the control of
    // a player who has left the game, and the copy they would own isn't created.
    if !crate::game::players::is_alive(state, copy_controller) {
        return Ok(None);
    }

    let (additional_modifications, starting_loyalty_from_casualty_sacrifice) = match &ability.effect
    {
        Effect::CopySpell {
            additional_modifications,
            starting_loyalty_from_casualty_sacrifice,
            ..
        } => (
            additional_modifications.clone(),
            *starting_loyalty_from_casualty_sacrifice,
        ),
        _ => (Vec::new(), false),
    };

    // Allocate a new stack ID for the copy.
    let copy_id = ObjectId(state.next_object_id);

    // CR 205.3m: the live creature-type list the CR 707.9 subtype exceptions
    // resolve against. The copy-exception handler only needs it when an
    // effect supplies additional modifications.
    let all_creature_types = if additional_modifications.is_empty() {
        &[]
    } else {
        state.all_creature_types.as_slice()
    };

    // CR 707.10: A spell copy is itself a spell on the stack. Ability stack
    // entries are objects too, but this engine does not store GameObjects for
    // activated/triggered ability entries; clone a GameObject only when the
    // copied stack entry already has one.
    let source_is_face_down = source_object.is_some_and(|obj| obj.face_down);
    let object = source_object.map(|source_obj| {
        if source_obj.face_down {
            // CR 702.168b + CR 707.2 + CR 707.10 + CR 707.10f + CR 708.2 + CR 708.5:
            // A copy of a face-down spell is face UP with only the original's copiable
            // values as they stand after the face-down layer (CR 613.2b: a 2/2
            // colorless nameless creature, plus ward {2} for disguise) — never live
            // non-copiable continuous effects such as Purelace's color change or
            // hidden card metadata (`back_face`,
            // `card_id`, printed identity). Build directly from `CopiableValues` BEFORE
            // applying copy-exception modifications so exceptions survive.
            let intrinsic_with_keyword_triggers = |obj: &GameObject| {
                let mut values = crate::game::printed_cards::intrinsic_copiable_values(obj);
                crate::game::printed_cards::ensure_keyword_triggers_for_copiable_values(
                    &mut values,
                );
                values
            };
            let copiable_values = if top_entry.departed_object.is_some() {
                intrinsic_with_keyword_triggers(source_obj)
            } else {
                crate::game::layers::compute_current_copiable_values(state, top_entry.entry.id)
                    .unwrap_or_else(|| intrinsic_with_keyword_triggers(source_obj))
            };
            // allow-raw-zone: spell-copy birth directly on stack has no from-zone event (CR 707.10).
            let mut copy_obj = GameObject::new(
                copy_id,
                CardId(0),
                copy_controller,
                String::new(),
                Zone::Stack,
            );
            crate::game::printed_cards::install_copiable_values_as_base(
                &mut copy_obj,
                &copiable_values,
            );
            copy_obj.is_token = true;
            // CR 707.12: if this copy is later cast ("you may cast the copy"), it is
            // cast from the zone the copied object is in.
            copy_obj.copied_from_zone = Some(crate::game::game_object::CastOrigin::of(source_obj));
            copy_obj.display_source = crate::game::game_object::DisplaySource::Token;
            apply_spell_copy_modifications(
                &mut copy_obj,
                &additional_modifications,
                starting_loyalty_from_casualty_sacrifice,
                top_entry.entry.ability(),
                all_creature_types,
            );
            return Box::new(copy_obj);
        }
        // CR 723.3d: the clone intentionally keeps `prepared_copy_source`, so a
        // copy of a spell cast as a prepare spell is itself a prepare spell;
        // `FilterProp::PrepareSpell` relies on this inheritance.
        let mut copy_obj = source_obj.clone();
        // CR 707.2 + CR 707.10: the redirect belongs to the spell cast through
        // the grant. The copy acquires the original's choices and characteristics.
        crate::game::casting_costs::retire_spell_graveyard_replacement_rider(&mut copy_obj);
        // CR 707.2 + CR 707.10: "that spell can't be countered" (Overmaster, Cavern of
        // Souls' mana) isn't a copiable value or a choice, and the copy isn't cast.
        crate::game::zones::retire_cast_counterprohibition(&mut copy_obj);
        // CR 123.1 + CR 707.2: stickers and their changes aren't copiable values.
        crate::game::stickers::remove_stickers_from_copy(&mut copy_obj);
        copy_obj.id = copy_id;
        // CR 707.10: "A copy of a spell is owned by the player under whose
        // control it was put on the stack."
        copy_obj.owner = copy_controller;
        copy_obj.controller = copy_controller;
        // allow-raw-zone: spell-copy birth directly on stack has no from-zone event (CR 707.10).
        copy_obj.zone = Zone::Stack;
        copy_obj.is_token = true;
        // CR 903.3 + CR 707.10: commander is a card designation, so a spell
        // copy is never a commander. Command-zone roles likewise belong only
        // to the designated card, not its copy.
        copy_obj.is_commander = false;
        copy_obj.signature_spell = None;
        // CR 707.10: A copy of a spell is put on the stack; it is not cast.
        // Inherit no cast-from-zone provenance — otherwise "if this spell was
        // cast from a graveyard" riders (Sevinne's Reclamation, issue #3283)
        // re-fire when a flashback copy resolves.
        copy_obj.cast_from_zone = None;
        // CR 707.12: if this copy is later cast ("you may cast the copy"), it is
        // cast from the zone the copied object is in.
        copy_obj.copied_from_zone = Some(crate::game::game_object::CastOrigin::of(source_obj));
        copy_obj.cast_controller = None;
        // CR 707.10: no mana was spent to cast a spell copy — reset the
        // cast-payment stamps so spend-color riders ("if {W}{W} was spent to
        // cast it", issue #5943) do not re-fire off the original's payment.
        copy_obj.clear_cast_payment_stamps();
        apply_spell_copy_modifications(
            &mut copy_obj,
            &additional_modifications,
            starting_loyalty_from_casualty_sacrifice,
            top_entry.entry.ability(),
            all_creature_types,
        );
        Box::new(copy_obj)
    });

    // CR 707.10: The copy has the same characteristics as the original, but its
    // identity is distinct.
    //   - CR 707.10 copies the announced additional and alternative cost
    //     decisions. A copy is not cast, so cast-only triggers still require
    //     the original SpellCast event; an entry trigger such as Offspring
    //     reads the copied decision on the resulting permanent.
    //   - Spell copies are new spell objects, so update internal source_id
    //     references throughout the spell ability chain to copy_id. Ability
    //     copies keep the original ability source (CR 707.10b), so their
    //     `SelfRef` effects still refer to the permanent/source that produced
    //     the copied ability.
    //   - Re-controller the resolved ability chain so opponent-controlled copies
    //     (Twincast, Gogo) resolve under the copying player.
    let copy_kind = {
        let mut kind = top_entry.entry.kind.clone();
        match &mut kind {
            StackEntryKind::Spell {
                card_id,
                ability: Some(ref mut a),
                ..
            } => {
                if source_is_face_down {
                    *card_id = CardId(0);
                }
                set_resolved_source_recursive(a, copy_id);
                clear_cast_from_zone_recursive(a);
                // CR 707.10: a copy of a spell isn't cast, so it must never
                // consume a once-per-turn CastWithAlternativeCost grant's slot.
                a.context.alt_cost_grant_source = None;
                // CR 707.10: a graveyard cast permission authorizes the original
                // cast only; the copy cannot consume it or inherit its ETB rider.
                a.context.graveyard_permission_authority = None;
                a.context.graveyard_permission_latch = None;
            }
            StackEntryKind::Spell {
                card_id,
                ability: None,
                ..
            } => {
                if source_is_face_down {
                    *card_id = CardId(0);
                }
            }
            StackEntryKind::ActivatedAbility { ability, .. } => {
                preserve_ability_copy_source_recursive(ability);
                // CR 610.3a + CR 707.10: the copy is put onto the stack now, so
                // only "until" events after this point can stop its move; it
                // does not inherit the events latched onto the original.
                ability.clear_duration_events_recursive();
            }
            StackEntryKind::TriggeredAbility { ability, .. } => {
                preserve_ability_copy_source_recursive(ability);
            }
            StackEntryKind::KeywordAction { .. } => {}
            // CR 707.10 copies a spell or ability; combat damage is neither.
            // The refusal lives in `stack_entry_cant_be_copied`, NOT in the
            // targeting layer — an untargeted `CopySpell` reaches
            // `state.stack.last()` without consulting any filter, so a
            // targeting-only argument would leave that route open. A no-op
            // rather than a panic, because this match also runs over
            // already-built copies.
            StackEntryKind::CombatDamage { .. } => {}
        }
        set_copied_kind_controller(&mut kind, copy_controller);
        kind
    };

    // CR 707.10 / CR 707.10b: spell copies source themselves; ability copies
    // have the same source as the original ability.
    let copy_source_id = stack_entry_source_id_for_copy(&copy_kind, copy_id);
    let entry = StackEntry {
        id: copy_id,
        source_id: copy_source_id,
        controller: copy_controller,
        kind: copy_kind,
    };

    if let (Some(sources), Some(object), StackEntryKind::Spell { .. }) =
        (batch_sources, source_object, &top_entry.entry.kind)
    {
        DepartedStackSpell::insert_source_if_absent(sources, top_entry.entry.id, || {
            DepartedStackSpell {
                entry: top_entry.entry.clone(),
                object: Box::new(object.clone()),
            }
        });
    }

    Ok(Some(StagedSpellCopy {
        entry,
        object,
        original_id: top_entry.entry.id,
        copied_trigger_firing: state
            .stack_trigger_firings
            .get(&top_entry.entry.id)
            .copied(),
        trigger_event_batch: state
            .stack_trigger_event_batches
            .get(&top_entry.entry.id)
            .cloned(),
    }))
}

/// CR 707.2 + CR 707.3 + CR 707.10: make a detached spell object's base the
/// copiable values it has as a copy (Kallist Rhoka's spell after the swap). A copy
/// of that spell, and its last-known record, must not fall back to the printed
/// card: neither is named by the effect that made the original a copy. A spell
/// that is no copy is left alone.
pub(crate) fn materialize_spell_copy_values(state: &GameState, spell: &mut GameObject) {
    // CR 708.2: a face-down spell's characteristics come from its face-down
    // state, which the spell-copy path reads itself.
    if spell.face_down || spell.layer1_copy_effect.is_none() {
        return;
    }
    let Some(values) = crate::game::layers::compute_current_copiable_values(state, spell.id) else {
        return;
    };
    let display = spell.display_identity();
    spell.install_display_identity_as_base(&display);
    // CR 707.2: the printed card's other face isn't part of what was copied.
    spell.back_face = None;
    spell.set_stored_perpetual_base(None);
    spell.modal_back_face = false;
    spell.transformed = false;
    crate::game::printed_cards::install_copiable_values_as_base(spell, &values);
    spell.layer1_copy_effect = None;
}

pub(super) fn may_retarget(ability: &ResolvedAbility) -> bool {
    matches!(
        ability.effect,
        Effect::CopySpell {
            retarget: CopyRetargetPermission::MayChooseNewTargets,
            ..
        }
    )
}

/// CR 707.10: put a prepared copy onto the stack. The copy-onto-stack
/// authority stamps the CR 701.27g copy-creation generation and emits
/// `StackPushed`.
fn publish(state: &mut GameState, copy: StagedSpellCopy, events: &mut Vec<GameEvent>) {
    if let Some(object) = copy.object {
        crate::game::zones::resolve_and_apply_copy_creation(state, *object);
    }
    if let Some(batch) = copy.trigger_event_batch {
        state
            .stack_trigger_event_batches
            .insert(copy.entry.id, batch);
    }
    crate::game::stack::push_copy_to_stack(state, copy.entry, copy.copied_trigger_firing, events);
}

/// Announces the targets of a spell copy that is on the stack with its targets
/// decided.
///
/// CR 707.10 + CR 603.2e: the copy is a new spell, so each object or player it
/// targets becomes its target now, once, even when several target positions
/// name it.
pub(in crate::game) fn emit_copy_targeting_events(
    state: &mut GameState,
    copy_id: ObjectId,
    events: &mut Vec<GameEvent>,
) {
    let Some(entry) = state.stack.iter().find(|entry| entry.id == copy_id) else {
        return;
    };
    // CR 707.10 + CR 707.10b: A spell copy has its own spell announcement. An
    // ability copy keeps the original ability's source and needs an
    // ability-targeter identity, which is not built here.
    let StackEntryKind::Spell { .. } = &entry.kind else {
        return;
    };
    // CR 115.9b: Ignore departed subjects, keeping present targets even if illegal.
    let mut targets = Vec::new();
    for target in crate::game::filter::stack_entry_counted_targets(state, entry)
        .into_iter()
        .flatten()
    {
        // CR 702.26b + CR 707.10c: A phased-out permanent is treated as though it
        // does not exist, so it does not become the copy's target. The copy still
        // keeps it as the target it was given.
        if matches!(&target, TargetRef::Object(id) if state.objects.get(id).is_some_and(GameObject::is_phased_out))
        {
            continue;
        }
        if !targets.contains(&target) {
            targets.push(target);
        }
    }
    if targets.is_empty() {
        return;
    }
    let controller = crate::game::stack::stack_object_controller(state, entry);
    let targeter = crate::game::casting::spell_targeter(state, copy_id);
    let start = events.len();
    crate::game::casting::emit_targeting_events(
        state, &targets, copy_id, controller, targeter, events,
    );

    // CR 603.2c + CR 603.3: Collect once before another copy choice can
    // pause resolution. Placement waits for the next priority.
    let span = crate::game::announcement_triggers::take_inline_trigger_span(state, events, start);
    if !span.is_empty() {
        crate::game::triggers::collect_paused_exit_triggers(state, &events[..span.end], span.start);
    }
}

fn emit_copy_resolved(source_id: ObjectId, events: &mut Vec<GameEvent>) {
    events.push(GameEvent::EffectResolved {
        kind: EffectKind::CopySpell,
        source_id,
        subject: None,
    });
}

fn spell_copied_event(copy: &StagedSpellCopy) -> Option<GameEvent> {
    let StackEntryKind::Spell { card_id, .. } = copy.entry.kind else {
        return None;
    };
    // CR 707.10: a copy of a spell is a spell on the stack, but it isn't cast.
    // Only spell copies emit `SpellCopied`: copying an activated or triggered
    // ability is not copying a spell, so Magecraft must not see it.
    Some(GameEvent::SpellCopied {
        card_id,
        controller: copy.entry.controller,
        object_id: copy.entry.id,
        original_id: copy.original_id,
    })
}

/// CR 603.2 + CR 707.10: Magecraft (`SpellCastOrCopy`) and other copy
/// observers react when a spell copy is created mid-resolution. Collect now
/// and leave placement to the next priority. CR 601.2h + CR 603.3: under a
/// live announcement it waits in that announcement's carrier instead.
fn collect_spell_copied(state: &mut GameState, events: &mut Vec<GameEvent>, event: &GameEvent) {
    events.push(event.clone());
    let copied_at = events.len() - 1;
    let owned =
        crate::game::announcement_triggers::take_inline_trigger_span(state, events, copied_at);
    if !owned.is_empty() {
        crate::game::triggers::collect_triggers_into_deferred(state, std::slice::from_ref(event));
        // CR 603.2c: collected once, here. Claim the occurrence so no later
        // collector of this action (the priority pass, the CopyRetarget walk)
        // collects it again.
        crate::game::announcement_triggers::claim_ordinary_collected_span(
            state,
            events,
            copied_at,
            copied_at + 1,
        );
    }
}

/// CR 405.3 + CR 608.2f + CR 707.10c: install the whole batch in the chosen
/// order before collecting any spell-copy observers.
pub(super) fn publish_batch(
    state: &mut GameState,
    copies: Vec<StagedSpellCopy>,
    source_id: ObjectId,
    events: &mut Vec<GameEvent>,
) {
    let mut published = Vec::with_capacity(copies.len());
    for copy in copies {
        published.push((copy.entry.id, spell_copied_event(&copy)));
        publish(state, copy, events);
    }
    let mut copied_spell = false;
    for (copy_id, event) in published {
        if let Some(event) = event {
            collect_spell_copied(state, events, &event);
            copied_spell = true;
        }
        // CR 707.10c: The batch is now on the stack with its chosen targets.
        emit_copy_targeting_events(state, copy_id, events);
        emit_copy_resolved(source_id, events);
    }
    drain_spell_copied_observer_triggers(state, events, copied_spell);
}

/// CR 707.9 + CR 707.2: Stamp copy exceptions onto a spell copy's GameObject at
/// creation (Ob Nixilis: "the copy isn't legendary and has starting loyalty X";
/// Iron Man, Bleeding Edge: "except the copy isn't legendary"; Tawnos, the
/// Toymaker: "except the copy is an artifact in addition to its other types").
///
/// SINGLE AUTHORITY. The exception grammar is shared with token-copy
/// (`Effect::CopyTokenOf`), so the *application* of the resulting
/// `ContinuousModification`s is shared too:
/// [`token_copy::apply_immediate_copy_token_modifications_to_object`] owns every
/// variant and stamps both the live and the base store, which is exactly what a
/// spell copy needs to survive the stack→token transition (CR 707.10f).
///
/// This previously re-implemented three variants (`RemoveSupertype`,
/// `AddKeyword`, `GrantTrigger`) with a silent `_ => {}` catch-all, so a spell
/// copy whose exception changed a TYPE or P/T — every "except the copy is a 1/1
/// Spirit / is an artifact in addition to its other types" card — parsed
/// correctly and was then dropped on the floor at resolution. The three
/// re-implemented arms were behaviourally identical to the shared authority's,
/// so delegating is a strict superset with no change for the cards that already
/// worked.
fn apply_spell_copy_modifications(
    copy_obj: &mut crate::game::game_object::GameObject,
    modifications: &[ContinuousModification],
    starting_loyalty_from_casualty_sacrifice: bool,
    source_ability: Option<&ResolvedAbility>,
    all_creature_types: &[String],
) {
    super::token_copy::apply_immediate_copy_token_modifications_to_object(
        copy_obj,
        modifications,
        all_creature_types,
    );
    if starting_loyalty_from_casualty_sacrifice {
        if let Some(power) = source_ability
            .and_then(|a| a.cost_paid_object.as_ref())
            .and_then(|snap| snap.lki.power.read(Reader::Ability))
        {
            let loyalty = power.max(0) as u32;
            // CR 306.5b: seed the entering face's printed loyalty, not live
            // counters — stack objects lose counters at the zone-change boundary
            // (CR 122.2), and ETB reads loyalty from the face values.
            //
            // Ordering: this runs AFTER the delegated modifications above, which
            // own the `SetStartingLoyalty { value }` arm (a FIXED override, e.g.
            // "except its starting loyalty is 1"). The two are mutually
            // exclusive by construction — casualty loyalty is DYNAMIC (the
            // sacrificed creature's power, CR 702.153a) and is therefore carried
            // by this flag rather than by a fixed modification, so no printed
            // card can emit both. Running last is nonetheless the correct
            // precedence: the casualty value is the card's own rider.
            copy_obj.base_loyalty = Some(loyalty);
            copy_obj.set_loyalty(Some(loyalty));
        }
    }
}

/// CR 117.2e + CR 603.3 + CR 603.3b: Collect each copy as it happens, but
/// place its triggers together at the next priority after resolution.
fn drain_spell_copied_observer_triggers(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
    spell_copied_collected: bool,
) {
    if !spell_copied_collected || state.resolving_stack_entry.is_some() {
        return;
    }
    // CR 603.2c: the resolving effect's buffer is the reducer action's, so
    // the drain's window ranges are claimed for the post-action pipeline.
    if let Some(wf) = crate::game::triggers::drain_on_action_buffer(
        state,
        events,
        crate::game::triggers::drain_deferred_triggers_after_stack_object_announcement,
    ) {
        state.set_waiting_for(wf);
    }
}

/// CR 707.10: "A copy of a spell is controlled by the player under whose
/// control it was put on the stack." For most copy effects (Twincast, Gogo)
/// that is the effect's controller — the player resolving the copy spell. But
/// for "that player may copy this spell" effects (the Chain cycle — Chain of
/// Acid / Plasma / Smog / Vapor), the copy is created by, and controlled by,
/// the *targeted* player, not the original spell's caster.
///
/// The targeted player arrives as a `TargetRef::Player` in `ability.targets`:
/// Chain of Smog's `CopySpell` sub-ability inherits the parent `Discard`'s
/// `[TargetRef::Player]` target during chain resolution. A copy effect targets
/// either a spell/ability to copy (`TargetRef::Object`) or — for the
/// player-anchored Chain pattern — the copying player; the two are disjoint, so
/// a `TargetRef::Player` in scope unambiguously identifies the copy's
/// controller.
fn copy_controller(ability: &ResolvedAbility) -> PlayerId {
    ability
        .targets
        .iter()
        .find_map(|target| match target {
            TargetRef::Player(player) => Some(*player),
            TargetRef::Object(_) => None,
        })
        .unwrap_or(ability.controller)
}

/// CR 707.10: Determine the player who puts the copy onto the stack (and thus
/// controls it). An explicit `TargetRef::Player` (the Chain cycle's inherited
/// player target) always wins. Otherwise an `Effect::CopySpell { copier:
/// Some(ref), .. }` override resolves a player relative to the controller — CR
/// 702.144a (Demonstrate) sets `copier: Opponent` so a chosen opponent copies.
/// With no target and no copier, the effect's controller copies
/// (Twincast/Casualty/Replicate).
pub(crate) fn resolve_copy_controller(state: &GameState, ability: &ResolvedAbility) -> PlayerId {
    if let Effect::CopySpell {
        copier: Some(cref), ..
    } = &ability.effect
    {
        // A declared player target (Chain cycle) takes precedence over the
        // copier override; otherwise resolve the override to a concrete player.
        let has_player_target = ability
            .targets
            .iter()
            .any(|t| matches!(t, TargetRef::Player(_)));
        if !has_player_target {
            if let Some(player) = resolve_copier_player(state, cref, ability.controller) {
                return player;
            }
        }
    }
    copy_controller(ability)
}

/// CR 702.144a + CR 102.2 / CR 102.3: Resolve a `copier` `ControllerRef` to a
/// concrete player relative to the copy's controller. Only the variants
/// meaningful as a copier are handled: `You` (the controller), `Opponent`
/// (the controller's opponent) and `TriggeringPlayer` (CR 707.10: "that player
/// copies it"). Other refs return `None`, so the caller falls
/// back to the default controller. NOTE: with multiple opponents, "choose an
/// opponent" (CR 702.144a) resolves to the first opponent in turn order; an
/// interactive multiplayer choice is left as a follow-up. In two-player games
/// (the common case) this is exact, since there is a single opponent.
fn resolve_copier_player(
    state: &GameState,
    cref: &ControllerRef,
    controller: PlayerId,
) -> Option<PlayerId> {
    match cref {
        ControllerRef::You => Some(controller),
        ControllerRef::Opponent => crate::game::players::opponents(state, controller)
            .into_iter()
            .next(),
        // CR 608.2c + CR 707.10: a copy created after a prompt still belongs to the player
        // named by the resolving ability's own trigger event.
        ControllerRef::TriggeringPlayer => crate::game::quantity::triggering_event_player(state)
            .or_else(|| {
                let entry = state.resolving_stack_entry.as_ref()?;
                crate::game::quantity::triggering_event_player_in(
                    state,
                    Some(crate::game::targeting::StackTriggerContext::for_entry(
                        state, entry,
                    )),
                )
            }),
        ControllerRef::ScopedPlayer
        | ControllerRef::TargetPlayer
        | ControllerRef::TargetOpponent
        | ControllerRef::DeclaredPlayer { .. }
        | ControllerRef::ParentTargetController
        | ControllerRef::EventTargetController
        | ControllerRef::ParentTargetOwner
        | ControllerRef::DefendingPlayer { .. }
        | ControllerRef::ChosenPlayer { .. }
        | ControllerRef::SourceChosenPlayer
        // CR 303.4b: Enchanted-player scope cannot resolve a copier. Fail closed.
        | ControllerRef::EnchantedPlayer
        // CR 102.1: no card scopes "the active player copies this spell";
        // fail closed (mirrors DefendingPlayer / EnchantedPlayer).
        | ControllerRef::ActivePlayer
        // CR 109.4 + CR 611.2: no card scopes a copier to a snapshotted player;
        // the lowering exists only for combat-requirement continuous effects.
        | ControllerRef::SpecificPlayer { .. } => None,
    }
}

/// CR 608.2h + CR 707.10: "that spell" is named by the resolving ability's trigger event, and
/// is read as it last existed if it has left the stack. A parked repetition of a plain copy
/// instruction gets that event back. A copy with a condition or another instruction attached
/// resumes without it, which is not a rules statement but the current limit of this helper
/// (follow-up #12703).
pub(super) fn push_plain_copy_trigger_context(
    state: &mut GameState,
    parked: &ResolvedAbility,
) -> Option<crate::game::triggers::TriggerEventContextSnapshot> {
    if !matches!(parked.effect, Effect::CopySpell { .. })
        || parked.condition.is_some()
        || parked.sub_ability.is_some()
        || parked.else_ability.is_some()
        || state.current_trigger_event.is_some()
    {
        return None;
    }
    let context = crate::game::targeting::StackTriggerContext::for_entry(
        state,
        state.resolving_stack_entry.as_ref()?,
    );
    let event = context.event?.clone();
    let events = context.events.to_vec();
    Some(crate::game::triggers::push_trigger_event_context(
        state,
        Some(&event),
        &events,
        None,
        None,
    ))
}

/// CR 707.10 + CR 614.1a: Apply active "copy an additional time" replacement
/// effects (Twinning Staff) to the number of copies a `CopySpell` effect would
/// create. `base` is the count the effect would otherwise produce (its
/// `repeat_for` value, or 1); the return value is the modified count.
///
/// Copies are produced by the generic `repeat_for` loop, not the
/// `ProposedEvent` replacement pipeline, so the count modification is applied
/// here at the copy-count site. Only copies of a *spell* are affected — copying
/// an activated/triggered ability (Gogo) is not "copying a spell" (CR 707.10).
/// Each `CopySpell` replacement controlled by the copy's controller folds its
/// `QuantityModification` into the count; purely additive `Plus` modifications
/// (the only shape in the current card pool) are order-independent, so no
/// CR 616.1 ordering choice is required.
pub(crate) fn copy_count_with_replacements(
    state: &GameState,
    ability: &ResolvedAbility,
    base: usize,
) -> usize {
    // CR 614.1: "If you would copy a spell *one or more times*" — a replacement
    // effect watches for a particular event that *would happen*. When the effect
    // would make zero copies (e.g. a "copy for each X" with X = 0) there is no
    // copy event to watch for, so the bonus must not apply.
    if base == 0 {
        return 0;
    }

    // CR 707.10 + CR 707.12: a copy of a card isn't a copied spell.
    if card_copied_to_be_cast(state, ability).is_some() {
        return base;
    }

    match copy_source_entry(state, ability) {
        CopySourceLookup::Source(source) => {
            copy_count_for_source(state, ability, &source.entry, base)
        }
        _ => base,
    }
}

pub(super) fn copy_count_for_source(
    state: &GameState,
    ability: &ResolvedAbility,
    source: &StackEntry,
    base: usize,
) -> usize {
    use crate::types::ability::QuantityModification;
    use crate::types::replacements::ReplacementEvent;

    // CR 707.10: Twinning Staff only modifies copying a *spell*, not an ability.
    if base == 0 || !matches!(source.kind, StackEntryKind::Spell { .. }) {
        return base;
    }

    // CR 707.10 / CR 614.1a: "if you would copy" — only the copy controller's
    // copy-additional replacements apply.
    let controller = resolve_copy_controller(state, ability);
    // Keep `count` as `usize` and widen the `u32` modification values into it.
    // Widening (`value as usize`) is always lossless; the earlier `base as u32`
    // was a narrowing cast that could truncate on 64-bit targets.
    let mut count = base;
    for (_idx, obj, def) in crate::game::functioning_abilities::active_replacements(state) {
        let source_functions =
            obj.zone == Zone::Battlefield || (obj.zone == Zone::Command && obj.is_emblem);
        if def.event != ReplacementEvent::CopySpell
            || obj.controller != controller
            || !source_functions
        {
            continue;
        }
        count = match def.quantity_modification {
            Some(QuantityModification::Times { factor }) => count.saturating_mul(factor as usize),
            Some(QuantityModification::Half) => count / 2,
            Some(QuantityModification::Plus { value }) => count.saturating_add(value as usize),
            Some(QuantityModification::Minus { value }) => count.saturating_sub(value as usize),
            // `Prevent` / unspecified is not a copy-count increase — leave as-is.
            Some(QuantityModification::Prevent) | None => count,
        };
    }
    count
}

/// CR 608.2h + CR 707.2: the copy source `copy_source_entry` resolved — the
/// entry to copy, plus (once the spell has left the stack) the object it had
/// while there.
struct CopySource {
    entry: StackEntry,
    /// `Some` only when `entry` came from a [`DepartedStackSpell`] record
    /// (`crate::types::game_state::DepartedStackSpell`) rather than a live
    /// stack object — `resolve` must read this object, not
    /// `state.objects.get(&entry.id)`, which could now name an unrelated
    /// later object at the same storage id. A departed ability
    /// (`targeting::TriggeringActivation::Departed` or
    /// `targeting::TriggeringObservedAbility::Departed`) has none: this engine
    /// stores no `GameObject` for an ability entry, so `resolve`'s
    /// `state.objects.get(&entry.id)` fallback finds nothing for it either.
    departed_object: Option<Box<GameObject>>,
}

impl CopySource {
    fn on_stack(entry: StackEntry) -> Self {
        Self {
            entry,
            departed_object: None,
        }
    }
}

enum CopySourceLookup {
    Source(Box<CopySource>),
    Gone,
    Absent,
}

/// CR 608.2h + CR 400.7: Adapt `targeting::triggering_spell`'s answer to a
/// [`CopySourceLookup`]. `Gone` means a spell-cast event named a spell with
/// neither a live entry nor a departed record; it differs from no source.
fn copy_source_from_triggering_spell(source: TriggeringSpell<'_>) -> CopySourceLookup {
    match source {
        TriggeringSpell::OnStack(entry) => {
            CopySourceLookup::Source(Box::new(CopySource::on_stack(entry.clone())))
        }
        TriggeringSpell::Departed(record) => CopySourceLookup::Source(Box::new(CopySource {
            entry: record.entry.clone(),
            departed_object: Some(record.object.clone()),
        })),
        TriggeringSpell::Gone => CopySourceLookup::Gone,
    }
}

/// CR 602.2a + CR 113.7a: Adapt `targeting::triggering_activation`'s answer to a
/// [`CopySourceLookup`]. `Departed` is the countered activation's last-known
/// entry; `Gone` means the named stack object has neither a live entry nor a
/// departed record; it differs from no source.
fn copy_source_from_triggering_activation(source: TriggeringActivation<'_>) -> CopySourceLookup {
    match source {
        TriggeringActivation::OnStack(entry) => {
            CopySourceLookup::Source(Box::new(CopySource::on_stack(entry.clone())))
        }
        // CR 707.10 + CR 113.7a: a countered activation is copied as it last existed.
        // An ability on the stack has no `GameObject` here, so there is no departed object.
        TriggeringActivation::Departed(entry) => CopySourceLookup::Source(Box::new(CopySource {
            entry: entry.clone(),
            departed_object: None,
        })),
        TriggeringActivation::Gone => CopySourceLookup::Gone,
    }
}

/// CR 608.2h + CR 707.10: Adapt `targeting::triggering_observed_ability`'s
/// answer to a [`CopySourceLookup`]. `Departed` is the countered observed
/// trigger's last-known entry; `Gone` means the named stack object has neither
/// a live entry nor a departed record; it differs from no source.
fn copy_source_from_triggering_observed_ability(
    source: TriggeringObservedAbility<'_>,
) -> CopySourceLookup {
    match source {
        TriggeringObservedAbility::OnStack(entry) => {
            CopySourceLookup::Source(Box::new(CopySource::on_stack(entry.clone())))
        }
        // CR 707.10 + CR 113.1c: a countered observed trigger is copied as it
        // last existed. An ability on the stack has no `GameObject` here, so
        // there is no departed object.
        TriggeringObservedAbility::Departed(entry) => {
            CopySourceLookup::Source(Box::new(CopySource {
                entry: entry.clone(),
                departed_object: None,
            }))
        }
        TriggeringObservedAbility::Gone => CopySourceLookup::Gone,
    }
}

fn copy_source_entry(state: &GameState, ability: &ResolvedAbility) -> CopySourceLookup {
    if let Effect::CopySpell {
        target, retarget, ..
    } = &ability.effect
    {
        if matches!(target, TargetFilter::TriggeringSource)
            || matches!(
                retarget,
                CopyRetargetPermission::RetargetEachCopyToIterationMember
            )
        {
            // CR 608.2h: with a spell-cast or stack-using activation event in
            // scope, its answer is authoritative — never fall through to
            // `triggering_spell_stack_entry`'s legacy `source_id` lookup, which
            // could otherwise re-find an unrelated entry that merely shares the
            // departed spell's former `source_id` (e.g. a sibling trigger still
            // waiting on the stack).
            if let Some(source) = crate::game::targeting::triggering_spell(state) {
                return copy_source_from_triggering_spell(source);
            }
            if let Some(source) = crate::game::targeting::triggering_activation(state) {
                return copy_source_from_triggering_activation(source);
            }
            if let Some(entry) = triggering_spell_stack_entry(state) {
                return CopySourceLookup::Source(Box::new(CopySource::on_stack(entry)));
            }
        }
    }
    // CR 707.10 + CR 607.2a (#5576 Saruman of Many Colors): an exile-linked copy
    // ("Copy the exiled card" → `ExiledBySource`; Isochron Scepter imprint →
    // `TrackedSet`) binds its source from the durable exile link / tracked set,
    // NOT from `ability.targets`. This MUST precede the generic
    // Object-target-on-stack lookup below: `resolve_ability_chain` propagates a
    // parent exile clause's chosen target ("exile target … card") onto this
    // CopySpell sub-ability, but that object is now in exile — not on the stack —
    // so the stack lookup would find nothing and (before this reordering) the
    // exile-linked branch was never reached, so the copy silently no-op'd.
    if let Effect::CopySpell { target, .. } = &ability.effect {
        if target.references_exiled_by_source() {
            return linked_exiled_cards(state, ability, target)
                .first()
                .and_then(|card| {
                    stack_entry_from_exiled_spell_object(state, *card, ability.controller)
                })
                .map(|entry| Box::new(CopySource::on_stack(entry)))
                .map_or(CopySourceLookup::Absent, CopySourceLookup::Source);
        }
        if references_tracked_set(target) {
            return copy_source_from_tracked_set(state, ability, target)
                .map(|entry| Box::new(CopySource::on_stack(entry)))
                .map_or(CopySourceLookup::Absent, CopySourceLookup::Source);
        }
        // CR 605.3b: "copy that ability" anaphoric to a mana ability's
        // activation names nothing on the stack — a mana ability never uses
        // it. Every lookup below (the anaphoric target's same-source entry,
        // the triggering-entry fallback, the top of the stack) would otherwise
        // bind an unrelated stack object. A declared target is still honoured.
        if target.is_context_ref()
            && matches!(
                state.current_trigger_event,
                Some(GameEvent::AbilityActivated {
                    kind: crate::types::events::ActivatedAbilityKind::Mana,
                    ..
                })
            )
        {
            return CopySourceLookup::Absent;
        }
    }
    // CR 400.7 + CR 603.7c: covers the partial-stale case, and is defence in
    // depth for any future caller of `copy_source_entry` that does not pass
    // through the guarded `resolve`.
    let target_id =
        ability
            .live_object_targets(state)
            .into_iter()
            .find_map(|target| match target {
                TargetRef::Object(id) => Some(id),
                TargetRef::Player(_) => None,
            });
    if let Some(target_id) = target_id {
        // CR 707.10 + CR 113.7a: the entry whose id is the target is the copied spell or ability; a later entry that only shares it as source, such as that spell's own storm trigger, is a different stack object.
        return state
            .stack
            .iter()
            .rev()
            .find(|entry| entry.id == target_id)
            .or_else(|| {
                state.stack.iter().rev().find(|entry| {
                    entry.source_id == target_id
                        || matches!(
                            &entry.kind,
                            StackEntryKind::ActivatedAbility {
                                source_id: activated_id,
                                ..
                            } if *activated_id == target_id
                        )
                })
            })
            .cloned()
            .map(|entry| Box::new(CopySource::on_stack(entry)))
            .map_or(CopySourceLookup::Absent, CopySourceLookup::Source);
    }
    if matches!(
        &ability.effect,
        Effect::CopySpell {
            target: TargetFilter::SelfRef,
            ..
        }
    ) {
        // CR 702.40a + CR 113.7a: a self-cast copy trigger ("when you cast this
        // spell, copy it" — Storm and the self-cast copy members) copies its own
        // spell as it last existed on the stack, so with a spell-cast event in
        // scope naming this ability's own source, defer to the same
        // on-stack/departed/gone authority as the `TriggeringSource` arm above —
        // no fall-through to the stack lookup below it.
        if let Some(GameEvent::SpellCast { object_id, .. }) = state.current_trigger_event.as_ref() {
            if *object_id == ability.source_id {
                if let Some(source) = crate::game::targeting::triggering_spell(state) {
                    return copy_source_from_triggering_spell(source);
                }
            }
        }
        // The source spell is normally still on the stack — Casualty's copy
        // trigger resolves while the spell waits beneath it.
        if let Some(entry) = state
            .stack
            .iter()
            .find(|entry| entry.id == ability.source_id)
            .cloned()
        {
            return CopySourceLookup::Source(Box::new(CopySource::on_stack(entry)));
        }
        // CR 707.10: When the `CopySpell` is the resolving spell's OWN effect
        // (the Chain cycle — "you may copy this spell"), `resolve_top` has
        // already popped that spell off the stack. Fall back to the resolving
        // stack entry stashed by `resolve_top` so the spell can still copy
        // itself.
        if let Some(entry) = state.resolving_stack_entry.as_ref() {
            if entry.id == ability.source_id {
                return CopySourceLookup::Source(Box::new(CopySource::on_stack(entry.clone())));
            }
        }
        return CopySourceLookup::Absent;
    }
    // CR 608.2k + CR 707.10: an ability-triggering observer ("that ability"
    // — Firebender Ascension, Aboleth Spawn) copies the observed stack entry
    // by its entry id, through the same on-stack/departed/gone authority as
    // the `TriggeringSource` arm above. Never `source_id`: sibling firings
    // share it (see the CR 608.2h comment above for the same trap). `None`
    // (the observed occurrence was removed during placement, CR 603.3d) and
    // an entry with no departed record both resolve to `Gone`, the clean
    // no-op; a countered observed trigger copies from its record (CR 608.2h).
    if let Some(source) = crate::game::targeting::triggering_observed_ability(state) {
        return copy_source_from_triggering_observed_ability(source);
    }
    if matches!(
        state.current_trigger_event,
        Some(GameEvent::AbilityTriggered { .. })
    ) {
        return CopySourceLookup::Gone;
    }
    // CR 608.2h: final untargeted fallback. With a spell-cast event in scope,
    // use its on-stack/departed/gone answer — never `triggering_spell_stack_entry`'s
    // `source_id` fallback or `state.stack.last()`, either of which can name a
    // stack object that is not the departed spell at all (a sibling trigger
    // entry whose `source_id` happens to equal the departed spell's id).
    if let Some(source) = crate::game::targeting::triggering_spell(state) {
        return copy_source_from_triggering_spell(source);
    }
    if let Some(source) = crate::game::targeting::triggering_activation(state) {
        return copy_source_from_triggering_activation(source);
    }
    if let Some(entry) = triggering_spell_stack_entry(state) {
        return CopySourceLookup::Source(Box::new(CopySource::on_stack(entry)));
    }
    // CR 113.7a + CR 605.3b: an activation event that names no stack entry (one
    // resolved through the mana-ability path — including an ability CR 605.1a
    // classifies as non-mana — or a state predating `stack_entry`) has nothing on
    // the stack that is "that ability" — the top of the stack is an unrelated object.
    if matches!(
        state.current_trigger_event,
        Some(GameEvent::AbilityActivated { .. })
    ) {
        return CopySourceLookup::Gone;
    }
    state
        .stack
        .last()
        .cloned()
        .map(|entry| Box::new(CopySource::on_stack(entry)))
        .map_or(CopySourceLookup::Absent, CopySourceLookup::Source)
}

fn references_tracked_set(filter: &TargetFilter) -> bool {
    match filter {
        TargetFilter::TrackedSet { .. } | TargetFilter::TrackedSetFiltered { .. } => true,
        TargetFilter::Or { filters } | TargetFilter::And { filters } => {
            filters.iter().any(references_tracked_set)
        }
        TargetFilter::Not { filter } => references_tracked_set(filter),
        _ => false,
    }
}

fn tracked_set_id_from_filter(filter: &TargetFilter) -> Option<TrackedSetId> {
    match filter {
        TargetFilter::TrackedSet { id } | TargetFilter::TrackedSetFiltered { id, .. } => Some(*id),
        TargetFilter::Or { filters } | TargetFilter::And { filters } => {
            filters.iter().find_map(tracked_set_id_from_filter)
        }
        TargetFilter::Not { filter } => tracked_set_id_from_filter(filter),
        _ => None,
    }
}

/// CR 707.10 + CR 406.6 + CR 607.2a (Isochron Scepter class / Hideaway
/// family): `CopySpell { ExiledBySource }` copies a card that was exiled by
/// an EARLIER, separately-resolved ability on this same source (an ETB
/// Imprint or a synthesized Hideaway ETB) — not by an earlier clause in this
/// same resolution chain (that case stays on the `TrackedSet` path via
/// `copy_source_from_tracked_set`). Resolved via the source's durable
/// `exile_links`, the same linked-ability lookup `cast_from_zone.rs` uses for
/// `CastFromZone { ExiledBySource }`. The cards come in the order in which they
/// were exiled. "Each card exiled with" (Arcane Bombardment) takes all; "the
/// exiled card" takes the first, also for a source that exiled several.
fn linked_exiled_cards(
    state: &GameState,
    ability: &ResolvedAbility,
    target: &TargetFilter,
) -> Vec<ObjectId> {
    let ctx = FilterContext::from_ability(ability);
    // CR 607.2a: a pile filter's direct `ExiledBySource` membership reads the link store once for this scan, not per candidate.
    let pile = crate::game::filter::scan_linked_pile(state, target, &ctx);
    let ctx = ctx.scoped_to(&pile);
    // CR 607.2a: the lookup is scoped by `ability.source_id` but kind-agnostic
    // (it matches ANY `ExileLinkKind` linked to this source), mirroring the
    // pre-existing `cast_from_zone.rs` linked-exile pattern. Accepted
    // limitation: no card links two different exile kinds to one source, so
    // this cannot pick the wrong pile.
    crate::game::players::linked_exile_cards_for_source(state, ability.source_id)
        .iter()
        .map(|link| link.exiled_id)
        .filter(|id| {
            state.objects.get(id).is_some_and(|obj| {
                obj.zone == Zone::Exile && matches_target_filter(state, *id, target, &ctx)
            })
        })
        .collect()
}

/// CR 707.10 + CR 702.153a (Isochron Scepter): `CopySpell { TrackedSet }` copies
/// an imprinted card from exile, not the top of the stack.
fn copy_source_from_tracked_set(
    state: &GameState,
    ability: &ResolvedAbility,
    target: &TargetFilter,
) -> Option<StackEntry> {
    if !references_tracked_set(target) {
        return None;
    }
    let effective_filter =
        crate::game::targeting::resolve_tracked_set_sentinel(state, target.clone());
    let tracked_set_id = tracked_set_id_from_filter(&effective_filter)
        .or_else(|| crate::game::targeting::latest_tracked_set_id(state))
        .or(state.chain_tracked_set_id)?;
    let ctx = FilterContext::from_ability(ability);
    // CR 607.2a: a pile filter's direct `ExiledBySource` membership reads the link store once for this scan, not per candidate.
    let pile = crate::game::filter::scan_linked_pile(state, &effective_filter, &ctx);
    let ctx = ctx.scoped_to(&pile);
    let source_id = state
        .tracked_object_sets
        .get(&tracked_set_id)?
        .iter()
        .copied()
        .find(|id| {
            state.objects.get(id).is_some_and(|obj| {
                obj.zone == Zone::Exile
                    && matches_target_filter(state, *id, &effective_filter, &ctx)
            })
        })?;
    stack_entry_from_exiled_spell_object(state, source_id, ability.controller)
}

fn stack_entry_from_exiled_spell_object(
    state: &GameState,
    object_id: ObjectId,
    controller: PlayerId,
) -> Option<StackEntry> {
    let obj = state.objects.get(&object_id)?;
    if obj.zone != Zone::Exile {
        return None;
    }
    let card_id = obj.card_id;
    let ability_def = spell_ability_definition(&obj.abilities)?;
    let mut resolved = build_resolved_from_def(&ability_def, object_id, controller);
    // CR 707.12: a copy of a card declares only the targets chosen for it.
    resolved.start_target_record_recursive();
    Some(StackEntry {
        id: object_id,
        source_id: object_id,
        controller,
        kind: StackEntryKind::Spell {
            card_id,
            ability: Some(Box::new(resolved)),
            casting_variant: CastingVariant::Normal,
            actual_mana_spent: 0,
        },
    })
}

fn spell_ability_definition(abilities: &[AbilityDefinition]) -> Option<AbilityDefinition> {
    abilities
        .iter()
        .find(|ability| ability.kind == AbilityKind::Spell)
        .cloned()
}

/// CR 601.2i + CR 603.2 + CR 707.10: "Copy that spell" / `Trigger_ThatSpell`
/// on a `SpellCast` trigger (Mendicant Core, Guidelight; Twincast-style copies
/// gated on optional costs). When another triggered ability sits above the cast
/// spell on the stack (Rhystic Study, Monastery Mentor, etc.), `stack.last()`
/// points at the wrong entry — bind from the triggering event's spell instead.
fn triggering_spell_stack_entry(state: &GameState) -> Option<StackEntry> {
    let event = state.current_trigger_event.as_ref()?;
    // CR 602.2a + CR 605.3b: an activation names its stack entry on the event,
    // which `targeting::triggering_activation` resolves; a mana ability never uses the
    // stack. A `source_id` match here would bind another activation of the same
    // source or a triggered ability it caused.
    if matches!(event, GameEvent::AbilityActivated { .. }) {
        return None;
    }
    let object_id = crate::game::targeting::extract_source_from_event(event)?;
    let mut fallback = None;
    for entry in state.stack.iter().rev() {
        if entry.id == object_id {
            return Some(entry.clone());
        }
        if fallback.is_none() && entry.source_id == object_id {
            fallback = Some(entry.clone());
        }
    }
    fallback
}

/// CR 608.2b + CR 101.2: only live, copyable members create a copy event.
pub(super) fn is_copyable_stack_member(state: &GameState, id: ObjectId) -> bool {
    state
        .stack
        .iter()
        .find(|entry| entry.id == id)
        .is_some_and(|entry| !stack_entry_cant_be_copied(state, entry, state.objects.get(&id)))
}

/// `object` is the copy source's object, resolved by the caller — the
/// departed record's object once the spell has left the stack, never a fresh
/// `state.objects.get(&entry.id)` lookup, which could now name an unrelated
/// later object reusing the same storage id (CR 400.7).
fn stack_entry_cant_be_copied(
    state: &GameState,
    entry: &StackEntry,
    object: Option<&GameObject>,
) -> bool {
    // CR 707.10 copies a spell or ability. Combat damage on the stack is
    // neither (CR 112.1 + CR 113.3b), so it is never a legal copy subject.
    //
    // This gate — not the targeting layer — is what has to refuse it. An
    // untargeted `CopySpell` never consults a target filter at all: it falls
    // back to `triggering_spell_stack_entry` and then to `state.stack.last()`,
    // so a combat-damage entry sitting on top would otherwise be duplicated
    // onto the stack.
    if matches!(entry.kind, StackEntryKind::CombatDamage { .. }) {
        return true;
    }

    if entry
        .ability()
        .is_some_and(|ability| ability.cant_be_copied)
    {
        return true;
    }

    object
        .map(|obj| {
            super::super::functioning_abilities::active_static_definitions(state, obj)
                .any(|sd| sd.mode == StaticMode::CantBeCopied)
        })
        .unwrap_or(false)
}

fn set_copied_kind_controller(kind: &mut StackEntryKind, controller: PlayerId) {
    match kind {
        StackEntryKind::Spell {
            ability: Some(ability),
            ..
        }
        | StackEntryKind::ActivatedAbility { ability, .. } => {
            ability.set_ability_controller_recursive(controller);
        }
        StackEntryKind::TriggeredAbility { ability, .. } => {
            ability.set_ability_controller_recursive(controller);
        }
        StackEntryKind::Spell { ability: None, .. }
        | StackEntryKind::KeywordAction { .. }
        // No resolved ability chain to re-controller.
        | StackEntryKind::CombatDamage { .. } => {}
    }
}

/// CR 707.10b: A copy is a new object; rewrite `source_id` on every link of
/// the resolved ability chain (the top-level effect plus its `sub_ability` /
/// `else_ability` descendants) so a `SelfRef` anywhere in the chain resolves
/// to the copy. Mirrors `ResolvedAbility::set_ability_controller_recursive`. Without this, the
/// Chain cycle's nested optional `CopySpell` would keep the original spell's
/// `source_id` and a second-generation copy could not find its source.
pub(crate) fn set_resolved_source_recursive(ability: &mut ResolvedAbility, source_id: ObjectId) {
    ability.source_id = source_id;
    for (_, child) in ability.child_links_mut() {
        set_resolved_source_recursive(child, source_id);
    }
}

/// CR 707.10 + CR 707.10b: Normalize a copied activated/triggered ability.
/// The copy keeps the original ability's source (unlike a spell copy, which
/// sources itself), so this only re-stamps `source_id` uniformly through the
/// chain — but it must ALSO clear `noted_mana_payment` (issue #6504):
/// CR 707.10 says a copy of an activated ability is not itself activated, so
/// it never paid a mana cost. A naive struct clone otherwise carries the
/// ORIGINAL activation's payment snapshot along for the ride, and
/// `Effect::NoteManaSpent` resolving on the copy (Jeweled Amulet's first
/// ability copied via Rings of Brighthearth or similar) would falsely note
/// mana colors the copy never paid.
fn preserve_ability_copy_source_recursive(ability: &mut ResolvedAbility) {
    let source_id = ability.source_id;
    set_resolved_source_recursive(ability, source_id);
    ability.clear_noted_mana_payment_recursive();
}

fn stack_entry_source_id_for_copy(kind: &StackEntryKind, copy_id: ObjectId) -> ObjectId {
    match kind {
        StackEntryKind::Spell { .. }
        | StackEntryKind::KeywordAction { .. }
        | StackEntryKind::CombatDamage { .. } => copy_id,
        StackEntryKind::ActivatedAbility { source_id, .. }
        | StackEntryKind::TriggeredAbility { source_id, .. } => *source_id,
    }
}

/// CR 707.10: Spell copies are not cast, so strip cast-origin metadata from
/// the copied ability chain before the copy resolves.
fn clear_cast_from_zone_recursive(ability: &mut ResolvedAbility) {
    ability.context.cast_from_zone = None;
    for (_, child) in ability.child_links_mut() {
        clear_cast_from_zone_recursive(child);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::game_object::GameObject;
    use crate::types::ability::{
        ControllerRef, CopyRetargetPermission, Effect, EffectScope, QuantityExpr, QuantityRef,
        TapStateChange, TargetFilter, TargetRef,
    };
    use crate::types::card_type::CoreType;
    use crate::types::counter::CounterType;
    use crate::types::game_state::WaitingFor;
    use crate::types::game_state::{
        CastingVariant, DepartedStackSpell, StackEntry, StackEntryKind,
    };
    use crate::types::identifiers::{CardId, ObjectId, ObjectIncarnationRef, TrackedSetId};
    use crate::types::keywords::Keyword;
    use crate::types::player::PlayerId;

    /// Helper: push a spell onto the stack with a matching GameObject.
    fn push_spell(
        state: &mut GameState,
        obj_id: ObjectId,
        card_id: CardId,
        owner: PlayerId,
        name: &str,
        ability: ResolvedAbility,
        variant: CastingVariant,
    ) {
        let obj = GameObject::new(obj_id, card_id, owner, name.to_string(), Zone::Stack);
        state.objects.insert(obj_id, obj);
        state.stack.push_back(StackEntry {
            id: obj_id,
            source_id: obj_id,
            controller: owner,
            kind: StackEntryKind::Spell {
                card_id,
                ability: Some(Box::new(ability)),
                casting_variant: variant,
                actual_mana_spent: 0,
            },
        });
    }

    #[test]
    fn test_copy_spell_duplicates_stack_entry() {
        let mut state = GameState::new_two_player(42);

        let original_ability = ResolvedAbility::new(
            Effect::DealDamage {
                amount: QuantityExpr::Fixed { value: 3 },
                target: TargetFilter::Any,
                damage_source: None,
                excess: None,
            },
            vec![],
            ObjectId(10),
            PlayerId(0),
        );

        push_spell(
            &mut state,
            ObjectId(10),
            CardId(1),
            PlayerId(0),
            "Lightning Bolt",
            original_ability.clone(),
            CastingVariant::Normal,
        );
        {
            let original = state
                .objects
                .get_mut(&ObjectId(10))
                .expect("original spell object exists");
            original.is_commander = true;
            original.mark_signature_spell();
        }

        let copy_ability = ResolvedAbility::new(
            Effect::CopySpell {
                target: TargetFilter::Any,
                retarget: CopyRetargetPermission::KeepOriginalTargets,
                copier: None,
                additional_modifications: Vec::new(),
                starting_loyalty_from_casualty_sacrifice: false,
            },
            vec![],
            ObjectId(20),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve(&mut state, &copy_ability, &mut events).unwrap();

        // Stack should have 2 entries now
        assert_eq!(state.stack.len(), 2);
        // Copy should have a different ID
        assert_ne!(state.stack[0].id, state.stack[1].id);

        // Engine bookkeeping: spell copies get a stack GameObject.
        let copy_id = state.stack[1].id;
        let copy_obj = state.objects.get(&copy_id).expect("copy object exists");
        assert!(copy_obj.is_token);
        assert_eq!(copy_obj.zone, Zone::Stack);
        assert!(
            !copy_obj.is_commander && !copy_obj.is_signature_spell(),
            "CR 903.3: a spell copy must not inherit command-zone card roles"
        );
        let original = state
            .objects
            .get(&ObjectId(10))
            .expect("original spell object remains");
        assert!(
            original.is_commander && original.is_signature_spell(),
            "clearing copied roles must not mutate the original card"
        );

        // Same spell kind
        match (&state.stack[0].kind, &state.stack[1].kind) {
            (
                StackEntryKind::Spell {
                    card_id: c1,
                    ability: Some(a1),
                    ..
                },
                StackEntryKind::Spell {
                    card_id: c2,
                    ability: Some(a2),
                    ..
                },
            ) => {
                assert_eq!(c1, c2);
                assert_eq!(
                    crate::types::ability::effect_variant_name(&a1.effect),
                    crate::types::ability::effect_variant_name(&a2.effect)
                );
            }
            _ => panic!("Expected both entries to be Spells with abilities"),
        }
    }

    /// CR 608.2h (issue #6877): a spell-cast event names a spell
    /// with neither a live stack entry nor a departed-spell record (never
    /// stamped — see `stack.rs::record_departed_stack_spell`'s
    /// `cast_occurrence` gate). Neither a `TriggeringSource` copy nor an
    /// untargeted `ParentTarget` copy (the Glimmervoid Basin shape) may push
    /// a copy of any stack object — in particular not the hostile sibling
    /// entry whose `source_id` happens to equal the departed spell's id.
    #[test]
    fn departed_spell_without_record_copies_no_stack_object() {
        for target in [TargetFilter::TriggeringSource, TargetFilter::ParentTarget] {
            let mut state = GameState::new_two_player(42);
            let spell_id = ObjectId(30);
            let krark_id = ObjectId(31);
            let sibling_entry_id = ObjectId(32);

            // S is in Hand — never stamped, so no departed record exists.
            let obj = GameObject::new(
                spell_id,
                CardId(1),
                PlayerId(0),
                "Draw Spell".to_string(),
                Zone::Hand,
            );
            state.objects.insert(spell_id, obj);
            state.current_trigger_event = Some(GameEvent::SpellCast {
                controller: PlayerId(0),
                object_id: spell_id,
                card_id: CardId(1),
                cast_mana_value: None,
                cast_mana_spent: None,
                cast_incarnation: None,
                linked_exile: Vec::new(),
            });
            // A hostile sibling stack entry whose `source_id` equals the
            // departed spell's id — must not be mistaken for it.
            state.stack.push_back(StackEntry {
                id: sibling_entry_id,
                source_id: spell_id,
                controller: PlayerId(0),
                kind: StackEntryKind::TriggeredAbility {
                    source_id: krark_id,
                    ability: Box::new(ResolvedAbility::new(
                        Effect::NoOp,
                        vec![],
                        krark_id,
                        PlayerId(0),
                    )),
                    condition: None,
                    trigger_event: None,
                    description: None,
                    source_name: String::new(),
                    subject_match_count: None,
                    damage_total: None,
                    die_result: None,
                    provenance: None,
                },
            });

            let ability = ResolvedAbility::new(
                Effect::CopySpell {
                    target: target.clone(),
                    retarget: CopyRetargetPermission::MayChooseNewTargets,
                    copier: None,
                    additional_modifications: Vec::new(),
                    starting_loyalty_from_casualty_sacrifice: false,
                },
                vec![],
                krark_id,
                PlayerId(0),
            );
            let mut events = Vec::new();
            let stack_len_before = state.stack.len();
            let result = resolve(&mut state, &ability, &mut events);
            assert!(
                result.is_ok(),
                "{target:?}: a departed spell with no record must resolve without copying, got {result:?}"
            );
            assert_eq!(
                state.stack.len(),
                stack_len_before,
                "{target:?}: no copy may be pushed onto the stack"
            );
            assert!(
                !events
                    .iter()
                    .any(|event| matches!(event, GameEvent::SpellCopied { .. })),
                "{target:?}: no SpellCopied event may be emitted"
            );
            assert!(
                events.iter().any(|event| matches!(
                    event,
                    GameEvent::EffectResolved {
                        kind: EffectKind::CopySpell,
                        source_id,
                        subject: None,
                    } if *source_id == krark_id
                )),
                "{target:?}: the no-op copy effect must emit EffectResolved"
            );
        }
    }

    /// CR 702.40a + CR 113.7a: the `SelfRef` arm's own-spell check
    /// (`*object_id == ability.source_id`) must gate the shared
    /// on-stack/departed/gone authority to the trigger's own spell — a
    /// different spell that happens to be the CURRENT trigger event must not
    /// be copied instead.
    #[test]
    fn self_ref_copy_trigger_copies_its_own_spell_not_the_current_trigger_event_spell() {
        let mut state = GameState::new_two_player(42);
        let self_spell_id = ObjectId(30);
        let other_spell_id = ObjectId(31);

        // S — the copy trigger's own spell, targeting P0.
        push_spell(
            &mut state,
            self_spell_id,
            CardId(1),
            PlayerId(0),
            "Self Spell",
            ResolvedAbility {
                targets: vec![TargetRef::Player(PlayerId(0))],
                ..ResolvedAbility::new(Effect::NoOp, vec![], self_spell_id, PlayerId(0))
            },
            CastingVariant::Normal,
        );
        // T — a different spell also on the stack, targeting P1.
        push_spell(
            &mut state,
            other_spell_id,
            CardId(2),
            PlayerId(0),
            "Other Spell",
            ResolvedAbility {
                targets: vec![TargetRef::Player(PlayerId(1))],
                ..ResolvedAbility::new(Effect::NoOp, vec![], other_spell_id, PlayerId(0))
            },
            CastingVariant::Normal,
        );
        // The game's current triggering event names T, not S.
        state.current_trigger_event = Some(GameEvent::SpellCast {
            controller: PlayerId(0),
            object_id: other_spell_id,
            card_id: CardId(2),
            cast_mana_value: None,
            cast_mana_spent: None,
            cast_incarnation: None,
            linked_exile: Vec::new(),
        });

        let ability = ResolvedAbility::new(
            Effect::CopySpell {
                target: TargetFilter::SelfRef,
                retarget: CopyRetargetPermission::MayChooseNewTargets,
                copier: None,
                additional_modifications: Vec::new(),
                starting_loyalty_from_casualty_sacrifice: false,
            },
            vec![],
            self_spell_id,
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events)
            .expect("self-cast copy trigger must still copy its own spell");
        let copy_targets = state
            .stack
            .back()
            .unwrap()
            .ability()
            .unwrap()
            .targets
            .clone();
        assert_eq!(
            copy_targets,
            vec![TargetRef::Player(PlayerId(0))],
            "the copy must be of S (this ability's own spell), not T"
        );
    }

    /// Companion (positive control) for `departed_spell_without_record_copies_no_stack_object`: with the spell still
    /// on the stack, the same spell-cast-event authority answers `OnStack`
    /// and the copy is created — the live path is unaffected.
    #[test]
    fn spell_cast_event_with_spell_still_on_stack_copies_the_live_entry() {
        let mut state = GameState::new_two_player(42);
        let spell_id = ObjectId(30);
        let krark_id = ObjectId(31);
        push_spell(
            &mut state,
            spell_id,
            CardId(1),
            PlayerId(0),
            "Draw Spell",
            ResolvedAbility::new(Effect::NoOp, vec![], spell_id, PlayerId(0)),
            CastingVariant::Normal,
        );
        state.current_trigger_event = Some(GameEvent::SpellCast {
            controller: PlayerId(0),
            object_id: spell_id,
            card_id: CardId(1),
            cast_mana_value: None,
            cast_mana_spent: None,
            cast_incarnation: None,
            linked_exile: Vec::new(),
        });
        let ability = ResolvedAbility::new(
            Effect::CopySpell {
                target: TargetFilter::TriggeringSource,
                retarget: CopyRetargetPermission::MayChooseNewTargets,
                copier: None,
                additional_modifications: Vec::new(),
                starting_loyalty_from_casualty_sacrifice: false,
            },
            vec![],
            krark_id,
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).expect("live entry must still copy");
        assert_eq!(
            state.stack.len(),
            2,
            "a copy must be pushed: {:?}",
            state.stack
        );
    }

    /// CR 608.2h + CR 400.7: the spell is on the
    /// stack at incarnation 3, but the resolving trigger is pinned to an
    /// EARLIER departed record (incarnation 1, a different target) — the pin
    /// must win: the copy carries the record's target, not the live entry's.
    #[test]
    fn pinned_trigger_copies_its_record_not_a_later_object_on_the_stack() {
        let spell_id = ObjectId(30);
        let krark_id = ObjectId(31);

        let mut state = GameState::new_two_player(42);
        push_spell(
            &mut state,
            spell_id,
            CardId(1),
            PlayerId(0),
            "Lightning Bolt",
            ResolvedAbility {
                targets: vec![TargetRef::Player(PlayerId(0))],
                ..ResolvedAbility::new(Effect::NoOp, vec![], spell_id, PlayerId(0))
            },
            CastingVariant::Normal,
        );
        state.objects.get_mut(&spell_id).unwrap().incarnation = 3;
        state.departed_stack_spells.insert(
            spell_id,
            im::HashMap::from_iter([(
                1,
                DepartedStackSpell {
                    entry: StackEntry {
                        id: ObjectId(99),
                        source_id: spell_id,
                        controller: PlayerId(0),
                        kind: StackEntryKind::Spell {
                            card_id: CardId(1),
                            ability: Some(Box::new(ResolvedAbility {
                                targets: vec![TargetRef::Player(PlayerId(1))],
                                ..ResolvedAbility::new(Effect::NoOp, vec![], spell_id, PlayerId(0))
                            })),
                            casting_variant: CastingVariant::Normal,
                            actual_mana_spent: 0,
                        },
                    },
                    object: Box::new(GameObject::new(
                        spell_id,
                        CardId(1),
                        PlayerId(0),
                        "Lightning Bolt".to_string(),
                        Zone::Hand,
                    )),
                },
            )]),
        );
        state.current_trigger_event = Some(GameEvent::SpellCast {
            controller: PlayerId(0),
            object_id: spell_id,
            card_id: CardId(1),
            cast_mana_value: None,
            cast_mana_spent: None,
            cast_incarnation: None,
            linked_exile: Vec::new(),
        });
        let mut resolving_ability =
            ResolvedAbility::new(Effect::NoOp, vec![], krark_id, PlayerId(0));
        resolving_ability.context.triggering_spell = Some(ObjectIncarnationRef::of(spell_id, 1));
        state.resolving_stack_entry = Some(StackEntry {
            id: ObjectId(98),
            source_id: krark_id,
            controller: PlayerId(0),
            kind: StackEntryKind::TriggeredAbility {
                source_id: krark_id,
                ability: Box::new(resolving_ability),
                condition: None,
                trigger_event: None,
                description: None,
                source_name: String::new(),
                subject_match_count: None,
                damage_total: None,
                die_result: None,
                provenance: None,
            },
        });

        let ability = ResolvedAbility::new(
            Effect::CopySpell {
                target: TargetFilter::TriggeringSource,
                retarget: CopyRetargetPermission::MayChooseNewTargets,
                copier: None,
                additional_modifications: Vec::new(),
                starting_loyalty_from_casualty_sacrifice: false,
            },
            vec![],
            krark_id,
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).expect("pinned record must still copy");
        let copy_id = state.stack.back().expect("copy pushed").id;
        let copy_targets = state
            .stack
            .back()
            .unwrap()
            .ability()
            .unwrap()
            .targets
            .clone();
        assert_eq!(
            copy_targets,
            vec![TargetRef::Player(PlayerId(1))],
            "the copy must carry the PINNED record's target, not the live entry's: copy_id={copy_id:?}"
        );
    }

    /// Pinned to the CURRENT incarnation (3) —
    /// the live entry answers, matching `spell_cast_event_with_spell_still_on_stack_copies_the_live_entry`.
    #[test]
    fn pinned_trigger_at_current_incarnation_copies_the_live_entry() {
        let spell_id = ObjectId(30);
        let krark_id = ObjectId(31);

        let mut state = GameState::new_two_player(42);
        push_spell(
            &mut state,
            spell_id,
            CardId(1),
            PlayerId(0),
            "Lightning Bolt",
            ResolvedAbility {
                targets: vec![TargetRef::Player(PlayerId(0))],
                ..ResolvedAbility::new(Effect::NoOp, vec![], spell_id, PlayerId(0))
            },
            CastingVariant::Normal,
        );
        state.objects.get_mut(&spell_id).unwrap().incarnation = 3;
        state.current_trigger_event = Some(GameEvent::SpellCast {
            controller: PlayerId(0),
            object_id: spell_id,
            card_id: CardId(1),
            cast_mana_value: None,
            cast_mana_spent: None,
            cast_incarnation: None,
            linked_exile: Vec::new(),
        });
        let mut resolving_ability =
            ResolvedAbility::new(Effect::NoOp, vec![], krark_id, PlayerId(0));
        resolving_ability.context.triggering_spell = Some(ObjectIncarnationRef::of(spell_id, 3));
        state.resolving_stack_entry = Some(StackEntry {
            id: ObjectId(98),
            source_id: krark_id,
            controller: PlayerId(0),
            kind: StackEntryKind::TriggeredAbility {
                source_id: krark_id,
                ability: Box::new(resolving_ability),
                condition: None,
                trigger_event: None,
                description: None,
                source_name: String::new(),
                subject_match_count: None,
                damage_total: None,
                die_result: None,
                provenance: None,
            },
        });

        let ability = ResolvedAbility::new(
            Effect::CopySpell {
                target: TargetFilter::TriggeringSource,
                retarget: CopyRetargetPermission::MayChooseNewTargets,
                copier: None,
                additional_modifications: Vec::new(),
                starting_loyalty_from_casualty_sacrifice: false,
            },
            vec![],
            krark_id,
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).expect("live entry must still copy");
        let copy_targets = state
            .stack
            .back()
            .unwrap()
            .ability()
            .unwrap()
            .targets
            .clone();
        assert_eq!(
            copy_targets,
            vec![TargetRef::Player(PlayerId(0))],
            "pinned to the current incarnation, the copy must carry the LIVE entry's target"
        );
    }

    /// CR 608.2h + CR 400.7: with no pin,
    /// the copy source is the highest (most recent) departed record.
    #[test]
    fn unpinned_trigger_copies_latest_record() {
        let spell_id = ObjectId(30);
        let krark_id = ObjectId(31);

        let mut state = GameState::new_two_player(42);
        let obj = GameObject::new(
            spell_id,
            CardId(1),
            PlayerId(0),
            "Lightning Bolt".to_string(),
            Zone::Hand,
        );
        state.objects.insert(spell_id, obj);
        let record = |target: PlayerId| DepartedStackSpell {
            entry: StackEntry {
                id: ObjectId(99),
                source_id: spell_id,
                controller: PlayerId(0),
                kind: StackEntryKind::Spell {
                    card_id: CardId(1),
                    ability: Some(Box::new(ResolvedAbility {
                        targets: vec![TargetRef::Player(target)],
                        ..ResolvedAbility::new(Effect::NoOp, vec![], spell_id, PlayerId(0))
                    })),
                    casting_variant: CastingVariant::Normal,
                    actual_mana_spent: 0,
                },
            },
            object: Box::new(GameObject::new(
                spell_id,
                CardId(1),
                PlayerId(0),
                "Lightning Bolt".to_string(),
                Zone::Hand,
            )),
        };
        state.departed_stack_spells.insert(
            spell_id,
            im::HashMap::from_iter([(1, record(PlayerId(1))), (3, record(PlayerId(0)))]),
        );
        state.current_trigger_event = Some(GameEvent::SpellCast {
            controller: PlayerId(0),
            object_id: spell_id,
            card_id: CardId(1),
            cast_mana_value: None,
            cast_mana_spent: None,
            cast_incarnation: None,
            linked_exile: Vec::new(),
        });
        // No `resolving_stack_entry` at all — no pin available.

        let ability = ResolvedAbility::new(
            Effect::CopySpell {
                target: TargetFilter::TriggeringSource,
                retarget: CopyRetargetPermission::MayChooseNewTargets,
                copier: None,
                additional_modifications: Vec::new(),
                starting_loyalty_from_casualty_sacrifice: false,
            },
            vec![],
            krark_id,
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).expect("latest record must still copy");
        let copy_targets = state
            .stack
            .back()
            .unwrap()
            .ability()
            .unwrap()
            .targets
            .clone();
        assert_eq!(
            copy_targets,
            vec![TargetRef::Player(PlayerId(0))],
            "with no pin, the copy must carry the HIGHEST-key (most recent) record's target"
        );
    }

    /// CR 707.10 (issue #5943): a spell copy is not cast — the copy born by
    /// `resolve(Effect::CopySpell)` must carry NO cast-payment record even
    /// though it clones the original object. All five stamps reset to their
    /// no-payment defaults; the original keeps its own record (reach-guard).
    #[test]
    fn spell_copy_resets_cast_payment_stamps() {
        let mut state = GameState::new_two_player(42);

        let original_ability = ResolvedAbility::new(
            Effect::GenericEffect {
                static_abilities: vec![],
                duration: None,
                target: None,
                end_cost: None,
            },
            vec![],
            ObjectId(10),
            PlayerId(0),
        );
        push_spell(
            &mut state,
            ObjectId(10),
            CardId(1),
            PlayerId(0),
            "Compleated Test Walker",
            original_ability,
            CastingVariant::Normal,
        );
        // Stamp all five cast-payment fields non-default, including a
        // synthetic Phyrexian life payment, to verify the copy reset.
        {
            let lki = state.objects[&ObjectId(10)].snapshot_for_mana_spent();
            let obj = state.objects.get_mut(&ObjectId(10)).unwrap();
            obj.mana_spent_to_cast = true;
            obj.colors_spent_to_cast
                .add(crate::types::mana::ManaColor::White, 2);
            obj.mana_spent_to_cast_amount = 2;
            obj.phyrexian_life_paid = 1;
            obj.mana_spent_source_snapshots.push(
                crate::types::game_state::ManaSpentSourceSnapshot {
                    source_id: ObjectId(10),
                    lki,
                },
            );
            obj.card_types.core_types = vec![CoreType::Planeswalker];
            obj.base_card_types = obj.card_types.clone();
            obj.set_loyalty(Some(5));
            obj.base_loyalty = Some(5);
            obj.keywords.push(Keyword::Compleated);
            obj.base_keywords.push(Keyword::Compleated);
        }

        let copy_ability = ResolvedAbility::new(
            Effect::CopySpell {
                target: TargetFilter::Any,
                retarget: CopyRetargetPermission::KeepOriginalTargets,
                copier: None,
                additional_modifications: Vec::new(),
                starting_loyalty_from_casualty_sacrifice: false,
            },
            vec![],
            ObjectId(20),
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve(&mut state, &copy_ability, &mut events).unwrap();

        let copy_id = state.stack.back().expect("copy on stack").id;
        assert_ne!(copy_id, ObjectId(10), "the copy is a distinct object");
        let copy = state.objects.get(&copy_id).expect("copy object exists");
        assert!(!copy.mana_spent_to_cast, "copy: bool must be default");
        assert!(
            copy.colors_spent_to_cast.is_empty(),
            "copy: per-color tally must be default (spend-color riders must not re-fire)"
        );
        assert_eq!(
            copy.mana_spent_to_cast_amount, 0,
            "copy: amount must be default"
        );
        assert_eq!(
            copy.phyrexian_life_paid, 0,
            "copy: Phyrexian life-payment count must be default"
        );
        assert!(
            copy.mana_spent_source_snapshots.is_empty(),
            "copy: payment-source snapshots must be default"
        );
        // Reach-guard: the ORIGINAL keeps its payment record — the reset hit
        // only the copy.
        assert_eq!(
            state.objects[&ObjectId(10)].mana_spent_to_cast_amount,
            2,
            "original keeps its own payment record"
        );
        assert_eq!(
            state.objects[&ObjectId(10)].phyrexian_life_paid,
            1,
            "original keeps its own Phyrexian life-payment record"
        );

        // Runtime regression: resolve the copied permanent spell through the
        // production stack/entry-replacement pipeline. If the copy inherited
        // the source's life payment, Compleated would reduce its 5 loyalty to 3.
        crate::game::stack::resolve_top(&mut state, &mut events);
        let copy = state
            .objects
            .get(&copy_id)
            .expect("copy persists after resolution");
        assert_eq!(
            copy.zone,
            Zone::Battlefield,
            "copy must resolve as a permanent"
        );
        assert_eq!(
            copy.counters(Reader::Outside).get(&CounterType::Loyalty),
            Some(&5),
            "CR 702.150a: a spell copy has no source Phyrexian life payment to reduce loyalty"
        );
    }

    /// GATE #2 — CR 702.10a + CR 603.1 + CR 608.3f / CR 707.10f: a spell copy's
    /// `additional_modifications` carrying `AddKeyword(Haste)` + `GrantTrigger`
    /// (Choreographed Sparks / Nalfeshnee's "the copy gains haste and \"...\"")
    /// must be stamped onto the copy's BOTH live and base keyword/trigger stores.
    /// The base stores are what survive the layer reset when the copy resolves
    /// into a token permanent, so this is the copy→token persistence proof.
    /// Reverting the `apply_spell_copy_modifications` AddKeyword/GrantTrigger arms
    /// drops the mods and fails every assertion below.
    #[test]
    fn spell_copy_applies_granted_haste_and_trigger_to_base_and_live_stores() {
        use crate::types::ability::{AbilityDefinition, AbilityKind, TriggerDefinition};
        use crate::types::keywords::Keyword;
        use crate::types::triggers::TriggerMode;

        let mut state = GameState::new_two_player(42);

        // A creature spell on the stack (a permanent spell — CR 608.3f).
        let creature_spell = ResolvedAbility::new(
            Effect::DealDamage {
                amount: QuantityExpr::Fixed { value: 0 },
                target: TargetFilter::Any,
                damage_source: None,
                excess: None,
            },
            vec![],
            ObjectId(10),
            PlayerId(0),
        );
        push_spell(
            &mut state,
            ObjectId(10),
            CardId(1),
            PlayerId(0),
            "Vanilla Beast",
            creature_spell,
            CastingVariant::Normal,
        );

        // The end-step sacrifice trigger the parser fold produces.
        let sac_trigger =
            TriggerDefinition::new(TriggerMode::Phase).execute(AbilityDefinition::new(
                AbilityKind::Spell,
                Effect::Sacrifice {
                    target: TargetFilter::SelfRef,
                    count: QuantityExpr::Fixed { value: 1 }.into(),
                    min_count: 0,
                },
            ));

        let copy_ability = ResolvedAbility::new(
            Effect::CopySpell {
                target: TargetFilter::Any,
                retarget: CopyRetargetPermission::KeepOriginalTargets,
                copier: None,
                additional_modifications: vec![
                    ContinuousModification::AddKeyword {
                        keyword: Keyword::Haste,
                    },
                    ContinuousModification::GrantTrigger {
                        trigger: Box::new(sac_trigger.clone()),
                    },
                ],
                starting_loyalty_from_casualty_sacrifice: false,
            },
            vec![],
            ObjectId(20),
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve(&mut state, &copy_ability, &mut events).unwrap();

        let copy_id = state.stack[1].id;
        let copy_obj = state.objects.get(&copy_id).expect("copy object exists");

        // Haste stamped into both live and base keyword stores (base survives the
        // battlefield-entry layer reset).
        assert!(
            // allow-raw-authority: test — asserts the copy object's OWN live keyword store.
            copy_obj.keywords.contains(&Keyword::Haste),
            "the copy must gain haste (live store)"
        );
        assert!(
            // allow-raw-authority: test — asserts the copy object's OWN base keyword store.
            copy_obj.base_keywords.contains(&Keyword::Haste),
            "the copy must gain haste in its BASE store so it survives copy→token"
        );
        // The end-step sacrifice trigger stamped into both stores.
        assert!(
            copy_obj
                .trigger_definitions
                .iter_all()
                .any(|t| t.definition == sac_trigger),
            "the copy must gain the granted end-step-sacrifice trigger (live store)"
        );
        assert!(
            copy_obj.base_trigger_definitions.contains(&sac_trigger),
            "the granted trigger must be in the BASE store so it survives copy→token"
        );
    }

    /// CR 702.144a + CR 707.10: a `CopySpell { copier: Some(Opponent) }` puts the
    /// copy onto the stack under an OPPONENT's control (Demonstrate's
    /// opponent-copy). In a two-player game the single opponent is chosen
    /// deterministically. Revert-discriminating: before the `copier` field the
    /// copy was always controlled by the effect's controller.
    #[test]
    fn copy_spell_copier_opponent_routes_copy_to_opponent() {
        let mut state = GameState::new_two_player(42);

        let original_ability = ResolvedAbility::new(
            Effect::DealDamage {
                amount: QuantityExpr::Fixed { value: 3 },
                target: TargetFilter::Any,
                damage_source: None,
                excess: None,
            },
            vec![],
            ObjectId(10),
            PlayerId(0),
        );
        push_spell(
            &mut state,
            ObjectId(10),
            CardId(1),
            PlayerId(0),
            "Lightning Bolt",
            original_ability,
            CastingVariant::Normal,
        );

        // The copy effect is controlled by P0, but `copier: Opponent` means P1
        // puts the copy onto the stack and controls it.
        let copy_ability = ResolvedAbility::new(
            Effect::CopySpell {
                target: TargetFilter::Any,
                retarget: CopyRetargetPermission::KeepOriginalTargets,
                copier: Some(ControllerRef::Opponent),
                additional_modifications: Vec::new(),
                starting_loyalty_from_casualty_sacrifice: false,
            },
            vec![],
            ObjectId(20),
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve(&mut state, &copy_ability, &mut events).unwrap();

        assert_eq!(state.stack.len(), 2, "the copy was added to the stack");
        let copy_id = state.stack[1].id;
        let copy_obj = state.objects.get(&copy_id).expect("copy object exists");
        assert_eq!(
            copy_obj.controller,
            PlayerId(1),
            "CR 702.144a: the chosen opponent controls the Demonstrate copy"
        );
        // The copy's resolved ability chain is re-controllered to the opponent.
        if let StackEntryKind::Spell {
            ability: Some(a), ..
        } = &state.stack[1].kind
        {
            assert_eq!(a.controller, PlayerId(1));
        } else {
            panic!("copy should be a Spell with an ability");
        }
    }

    /// CR 702.144a + CR 608.2c: Demonstrate's opponent copy is conditional on
    /// the controller accepting the optional self-copy. A declined optional
    /// self-copy must not run the opponent sub-copy.
    #[test]
    fn demonstrate_decline_skips_opponent_subcopy() {
        let mut state = GameState::new_two_player(42);

        let original_ability = ResolvedAbility::new(
            Effect::DealDamage {
                amount: QuantityExpr::Fixed { value: 3 },
                target: TargetFilter::Any,
                damage_source: None,
                excess: None,
            },
            vec![],
            ObjectId(10),
            PlayerId(0),
        );
        push_spell(
            &mut state,
            ObjectId(10),
            CardId(1),
            PlayerId(0),
            "Creative Technique",
            original_ability,
            CastingVariant::Normal,
        );

        let opponent_copy = ResolvedAbility::new(
            Effect::CopySpell {
                target: TargetFilter::SelfRef,
                retarget: CopyRetargetPermission::MayChooseNewTargets,
                copier: Some(ControllerRef::Opponent),
                additional_modifications: Vec::new(),
                starting_loyalty_from_casualty_sacrifice: false,
            },
            vec![],
            ObjectId(10),
            PlayerId(0),
        );
        let mut demonstrate = ResolvedAbility::new(
            Effect::CopySpell {
                target: TargetFilter::SelfRef,
                retarget: CopyRetargetPermission::MayChooseNewTargets,
                copier: None,
                additional_modifications: Vec::new(),
                starting_loyalty_from_casualty_sacrifice: false,
            },
            vec![],
            ObjectId(10),
            PlayerId(0),
        )
        .sub_ability(opponent_copy);
        demonstrate.optional = true;

        let mut events = Vec::new();
        crate::game::effects::resolve_ability_chain(&mut state, &demonstrate, &mut events, 0)
            .unwrap();

        assert!(
            matches!(state.waiting_for, WaitingFor::OptionalEffectChoice { .. }),
            "Demonstrate self-copy should pause for the optional choice"
        );

        crate::game::engine::apply_as_current(
            &mut state,
            crate::types::actions::GameAction::DecideOptionalEffect { accept: false },
        )
        .unwrap();

        assert_eq!(
            state.stack.len(),
            1,
            "declining Demonstrate must not put either copy onto the stack"
        );
        assert!(
            state.active_ability_continuation().is_none(),
            "declining Demonstrate must not leave the opponent copy queued"
        );
        assert!(
            state
                .objects
                .values()
                .all(|obj| !obj.is_token || obj.zone != Zone::Stack),
            "declining Demonstrate must not create a spell-copy token"
        );
    }

    /// CR 707.10: `copier: None` (the default for Twincast/Casualty/Replicate)
    /// keeps the copy under the effect controller's control — the new field is
    /// inert unless explicitly set.
    #[test]
    fn copy_spell_copier_none_keeps_controller() {
        let mut state = GameState::new_two_player(42);
        let original_ability = ResolvedAbility::new(
            Effect::DealDamage {
                amount: QuantityExpr::Fixed { value: 3 },
                target: TargetFilter::Any,
                damage_source: None,
                excess: None,
            },
            vec![],
            ObjectId(10),
            PlayerId(0),
        );
        push_spell(
            &mut state,
            ObjectId(10),
            CardId(1),
            PlayerId(0),
            "Lightning Bolt",
            original_ability,
            CastingVariant::Normal,
        );
        let copy_ability = ResolvedAbility::new(
            Effect::CopySpell {
                target: TargetFilter::Any,
                retarget: CopyRetargetPermission::KeepOriginalTargets,
                copier: None,
                additional_modifications: Vec::new(),
                starting_loyalty_from_casualty_sacrifice: false,
            },
            vec![],
            ObjectId(20),
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve(&mut state, &copy_ability, &mut events).unwrap();

        let copy_id = state.stack[1].id;
        let copy_obj = state.objects.get(&copy_id).expect("copy object exists");
        assert_eq!(copy_obj.controller, PlayerId(0));
    }

    /// CR 707.10: an explicit `TargetRef::Player` (the Chain cycle's inherited
    /// player target) takes precedence over a `copier` override — guards the
    /// `has_player_target` short-circuit in `resolve_copy_controller`.
    #[test]
    fn copy_spell_explicit_player_target_beats_copier() {
        let mut state = GameState::new_two_player(42);
        let original_ability = ResolvedAbility::new(
            Effect::DealDamage {
                amount: QuantityExpr::Fixed { value: 3 },
                target: TargetFilter::Any,
                damage_source: None,
                excess: None,
            },
            vec![],
            ObjectId(10),
            PlayerId(0),
        );
        push_spell(
            &mut state,
            ObjectId(10),
            CardId(1),
            PlayerId(0),
            "Lightning Bolt",
            original_ability,
            CastingVariant::Normal,
        );
        // copier says "You" (P0), but an explicit player target (P1) must win.
        let copy_ability = ResolvedAbility::new(
            Effect::CopySpell {
                target: TargetFilter::Any,
                retarget: CopyRetargetPermission::KeepOriginalTargets,
                copier: Some(ControllerRef::You),
                additional_modifications: Vec::new(),
                starting_loyalty_from_casualty_sacrifice: false,
            },
            vec![TargetRef::Player(PlayerId(1))],
            ObjectId(20),
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve(&mut state, &copy_ability, &mut events).unwrap();
        let copy_id = state.stack[1].id;
        assert_eq!(
            state.objects.get(&copy_id).unwrap().controller,
            PlayerId(1),
            "an explicit player target must control the copy over the copier override"
        );
    }

    /// CR 707.10: `copier: Some(You)` resolves to the effect controller.
    #[test]
    fn copy_spell_copier_you_resolves_to_controller() {
        let mut state = GameState::new_two_player(42);
        let original_ability = ResolvedAbility::new(
            Effect::DealDamage {
                amount: QuantityExpr::Fixed { value: 3 },
                target: TargetFilter::Any,
                damage_source: None,
                excess: None,
            },
            vec![],
            ObjectId(10),
            PlayerId(0),
        );
        push_spell(
            &mut state,
            ObjectId(10),
            CardId(1),
            PlayerId(0),
            "Lightning Bolt",
            original_ability,
            CastingVariant::Normal,
        );
        let copy_ability = ResolvedAbility::new(
            Effect::CopySpell {
                target: TargetFilter::Any,
                retarget: CopyRetargetPermission::KeepOriginalTargets,
                copier: Some(ControllerRef::You),
                additional_modifications: Vec::new(),
                starting_loyalty_from_casualty_sacrifice: false,
            },
            vec![],
            ObjectId(20),
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve(&mut state, &copy_ability, &mut events).unwrap();
        let copy_id = state.stack[1].id;
        assert_eq!(state.objects.get(&copy_id).unwrap().controller, PlayerId(0));
    }

    /// Back-compat: the new `copier` field is `#[serde(default, skip_serializing_if
    /// = "Option::is_none")]`, so `None` is omitted from serialized card data
    /// (older JSON without the field still loads) and a set copier round-trips.
    #[test]
    fn copy_spell_copier_serde_default_and_roundtrip() {
        let none = Effect::CopySpell {
            target: TargetFilter::Any,
            retarget: CopyRetargetPermission::KeepOriginalTargets,
            copier: None,
            additional_modifications: Vec::new(),
            starting_loyalty_from_casualty_sacrifice: false,
        };
        let json_none = serde_json::to_string(&none).unwrap();
        assert!(
            !json_none.contains("copier"),
            "copier: None must be skipped so existing serialized data is unchanged"
        );
        // Old data (no `copier` key) deserializes back to `None`.
        assert_eq!(serde_json::from_str::<Effect>(&json_none).unwrap(), none);

        let with = Effect::CopySpell {
            target: TargetFilter::Any,
            retarget: CopyRetargetPermission::MayChooseNewTargets,
            copier: Some(ControllerRef::Opponent),
            additional_modifications: Vec::new(),
            starting_loyalty_from_casualty_sacrifice: false,
        };
        let json = serde_json::to_string(&with).unwrap();
        assert!(json.contains("copier"));
        assert_eq!(serde_json::from_str::<Effect>(&json).unwrap(), with);
    }

    #[test]
    fn copy_spell_preserves_cost_decisions_but_not_cast_provenance() {
        let mut state = GameState::new_two_player(42);

        let mut original_ability = ResolvedAbility::new(
            Effect::CopyTokenOf {
                target: TargetFilter::SelfRef,
                owner: TargetFilter::Controller,
                source_filter: None,
                enters_attacking: false,
                attack_destination:
                    crate::types::ability::TokenAttackDestination::ControllerChooses,
                tapped: false,
                count: QuantityExpr::Ref {
                    qty: crate::types::ability::QuantityRef::AdditionalCostPaymentCount,
                },
                extra_keywords: vec![],
                additional_modifications: vec![],
            },
            vec![],
            ObjectId(10),
            PlayerId(0),
        );
        original_ability.context.additional_cost_paid = true;
        original_ability.context.alternative_mana_cost_paid = true;
        original_ability.context.alt_cost_grant_source = Some(ObjectId(99));
        original_ability.context.additional_cost_payment_count = 2;
        original_ability.context.kickers_paid = vec![crate::types::ability::KickerVariant::First];
        push_spell(
            &mut state,
            ObjectId(10),
            CardId(1),
            PlayerId(0),
            "Endless Foot Assault",
            original_ability,
            CastingVariant::Normal,
        );
        {
            let obj = state.objects.get_mut(&ObjectId(10)).unwrap();
            obj.additional_cost_payment_count = 2;
            obj.kickers_paid = vec![crate::types::ability::KickerVariant::First];
        }

        let copy_ability = ResolvedAbility::new(
            Effect::CopySpell {
                target: TargetFilter::Any,
                retarget: CopyRetargetPermission::KeepOriginalTargets,
                copier: None,
                additional_modifications: Vec::new(),
                starting_loyalty_from_casualty_sacrifice: false,
            },
            vec![],
            ObjectId(20),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve(&mut state, &copy_ability, &mut events).unwrap();

        let copy_id = state.stack.back().expect("copy on stack").id;
        assert_eq!(
            state.objects[&copy_id].additional_cost_payment_count, 2,
            "the count-bearing Squad choice is copied"
        );
        assert_eq!(state.objects[&copy_id].kickers_paid.len(), 1);
        let copy_context = state.stack.back().and_then(StackEntry::ability).unwrap();
        assert!(copy_context.context.additional_cost_paid);
        assert!(copy_context.context.alternative_mana_cost_paid);
        assert_eq!(copy_context.context.additional_cost_payment_count, 2);
        assert_eq!(copy_context.context.kickers_paid.len(), 1);
        assert!(copy_context.context.alt_cost_grant_source.is_none());
        assert_eq!(
            state
                .stack
                .front()
                .and_then(StackEntry::ability)
                .unwrap()
                .context
                .alt_cost_grant_source,
            Some(ObjectId(99)),
            "the original cast retains its own grant provenance"
        );
    }

    #[test]
    fn test_copy_spell_empty_stack_returns_error() {
        let mut state = GameState::new_two_player(42);
        assert!(state.stack.is_empty());

        let ability = ResolvedAbility::new(
            Effect::CopySpell {
                target: TargetFilter::Any,
                retarget: CopyRetargetPermission::KeepOriginalTargets,
                copier: None,
                additional_modifications: Vec::new(),
                starting_loyalty_from_casualty_sacrifice: false,
            },
            vec![],
            ObjectId(20),
            PlayerId(0),
        );
        let mut events = Vec::new();

        let result = resolve(&mut state, &ability, &mut events);
        assert!(result.is_err());
    }

    #[test]
    fn test_copy_spell_with_targets_enters_retarget() {
        let mut state = GameState::new_two_player(42);

        let original_ability = ResolvedAbility::new(
            Effect::DealDamage {
                amount: QuantityExpr::Fixed { value: 3 },
                target: TargetFilter::Any,
                damage_source: None,
                excess: None,
            },
            vec![TargetRef::Object(ObjectId(50))],
            ObjectId(10),
            PlayerId(0),
        );

        push_spell(
            &mut state,
            ObjectId(10),
            CardId(1),
            PlayerId(0),
            "Lightning Bolt",
            original_ability,
            CastingVariant::Normal,
        );

        let copy_ability = ResolvedAbility::new(
            Effect::CopySpell {
                target: TargetFilter::Any,
                retarget: CopyRetargetPermission::MayChooseNewTargets,
                copier: None,
                additional_modifications: Vec::new(),
                starting_loyalty_from_casualty_sacrifice: false,
            },
            vec![],
            ObjectId(20),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve(&mut state, &copy_ability, &mut events).unwrap();

        // CR 707.10c: Copy has targets → should enter CopyRetarget.
        assert!(matches!(state.waiting_for, WaitingFor::CopyRetarget { .. }));
        // Copy should still be on the stack
        assert_eq!(state.stack.len(), 2);
    }

    /// CR 115.1 / CR 707.10c: a copy effect WITHOUT the "you may choose new
    /// targets" clause keeps the original spell's targets — even though the
    /// copied spell has targets, no `CopyRetarget` choice is armed.
    #[test]
    fn test_copy_spell_keep_targets_skips_retarget_despite_targets() {
        let mut state = GameState::new_two_player(42);

        let original_ability = ResolvedAbility::new(
            Effect::DealDamage {
                amount: QuantityExpr::Fixed { value: 3 },
                target: TargetFilter::Any,
                damage_source: None,
                excess: None,
            },
            vec![TargetRef::Object(ObjectId(50))],
            ObjectId(10),
            PlayerId(0),
        );

        push_spell(
            &mut state,
            ObjectId(10),
            CardId(1),
            PlayerId(0),
            "Lightning Bolt",
            original_ability,
            CastingVariant::Normal,
        );

        let copy_ability = ResolvedAbility::new(
            Effect::CopySpell {
                target: TargetFilter::Any,
                retarget: CopyRetargetPermission::KeepOriginalTargets,
                copier: None,
                additional_modifications: Vec::new(),
                starting_loyalty_from_casualty_sacrifice: false,
            },
            vec![],
            ObjectId(20),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve(&mut state, &copy_ability, &mut events).unwrap();

        // KeepOriginalTargets → no retarget choice, resolution completes.
        assert!(!matches!(
            state.waiting_for,
            WaitingFor::CopyRetarget { .. }
        ));
        assert_eq!(state.stack.len(), 2);
        // The copy retains the original's declared target.
        let copy_entry = state.stack.back().unwrap();
        assert_eq!(
            copy_entry.ability().map(|a| a.targets.as_slice()),
            Some([TargetRef::Object(ObjectId(50))].as_slice())
        );
        assert!(events
            .iter()
            .any(|e| matches!(e, GameEvent::EffectResolved { .. })));
    }

    #[test]
    fn test_copy_spell_without_targets_skips_retarget() {
        let mut state = GameState::new_two_player(42);

        let original_ability = ResolvedAbility::new(
            Effect::Draw {
                count: QuantityExpr::Fixed { value: 2 },
                target: TargetFilter::Controller,
            },
            vec![],
            ObjectId(10),
            PlayerId(0),
        );

        push_spell(
            &mut state,
            ObjectId(10),
            CardId(1),
            PlayerId(0),
            "Divination",
            original_ability,
            CastingVariant::Normal,
        );

        let copy_ability = ResolvedAbility::new(
            Effect::CopySpell {
                target: TargetFilter::Any,
                retarget: CopyRetargetPermission::KeepOriginalTargets,
                copier: None,
                additional_modifications: Vec::new(),
                starting_loyalty_from_casualty_sacrifice: false,
            },
            vec![],
            ObjectId(20),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve(&mut state, &copy_ability, &mut events).unwrap();

        // No targets → should NOT enter CopyRetarget, should emit EffectResolved
        assert!(!matches!(
            state.waiting_for,
            WaitingFor::CopyRetarget { .. }
        ));
        assert!(events
            .iter()
            .any(|e| matches!(e, GameEvent::EffectResolved { .. })));
    }

    /// Helper: push a triggered ability onto the stack (no targets).
    fn push_trigger(
        state: &mut GameState,
        obj_id: ObjectId,
        card_id: CardId,
        owner: PlayerId,
        ability: ResolvedAbility,
    ) {
        push_trigger_with_event(state, obj_id, card_id, owner, ability, None);
    }

    /// Helper: push a triggered ability onto the stack with an optional trigger event.
    fn push_trigger_with_event(
        state: &mut GameState,
        obj_id: ObjectId,
        card_id: CardId,
        owner: PlayerId,
        ability: ResolvedAbility,
        trigger_event: Option<GameEvent>,
    ) {
        let obj = crate::game::game_object::GameObject::new(
            obj_id,
            card_id,
            owner,
            "Trigger Token".to_string(),
            Zone::Stack,
        );
        state.objects.insert(obj_id, obj);
        state.stack.push_back(StackEntry {
            id: obj_id,
            source_id: obj_id,
            controller: owner,
            kind: StackEntryKind::TriggeredAbility {
                source_id: obj_id,
                ability: Box::new(ability),
                condition: None,
                trigger_event,
                description: None,
                source_name: String::new(),
                subject_match_count: None,
                damage_total: None,
                die_result: None,
                provenance: None,
            },
        });
    }

    /// CR 702.153a (Casualty): When another trigger sits between the original
    /// spell and the Casualty copy trigger, SelfRef lookup must find the spell
    /// by source_id rather than using stack.last().
    #[test]
    fn test_copy_spell_selfref_finds_spell_past_intermediate_trigger() {
        let mut state = GameState::new_two_player(42);

        // Push original targeted spell (Anguished Unmaking-style)
        let original_ability = ResolvedAbility::new(
            Effect::ChangeZone {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                origin: None,
                destination: crate::types::zones::Zone::Exile,
                target: TargetFilter::Any,
                owner_library: false,
                enter_transformed: false,
                enters_under: None,
                enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                enters_attacking: false,
                up_to: false,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                enters_modified_if: None,
            },
            vec![TargetRef::Object(ObjectId(99))],
            ObjectId(10),
            PlayerId(0),
        );
        push_spell(
            &mut state,
            ObjectId(10),
            CardId(1),
            PlayerId(0),
            "Anguished Unmaking",
            original_ability.clone(),
            CastingVariant::Normal,
        );

        // Push an intermediate triggered ability (e.g. Monastery Mentor token trigger)
        let mentor_ability = ResolvedAbility::new(
            Effect::Token {
                attack_requirement: None,
                enters_blocking: None,
                name: "Monk".to_string(),
                power: crate::types::ability::PtValue::Fixed(1),
                toughness: crate::types::ability::PtValue::Fixed(1),
                types: vec![],
                colors: vec![],
                keywords: vec![],
                tapped: false,
                count: QuantityExpr::Fixed { value: 1 },
                owner: TargetFilter::Controller,
                attach_to: None,
                enters_attacking: false,
                attack_destination:
                    crate::types::ability::TokenAttackDestination::ControllerChooses,
                supertypes: vec![],
                static_abilities: vec![],
                enter_with_counters: vec![],
                additional_members: Vec::new(),
            },
            vec![],
            ObjectId(11),
            PlayerId(0),
        );
        push_trigger(
            &mut state,
            ObjectId(11),
            CardId(2),
            PlayerId(0),
            mentor_ability,
        );

        // Simulate resolve_top popping the Casualty copy trigger (top of stack).
        // The Casualty ability has source_id = 10 (Anguished Unmaking) and SelfRef target.
        let casualty_ability = ResolvedAbility::new(
            Effect::CopySpell {
                target: TargetFilter::SelfRef,
                retarget: CopyRetargetPermission::MayChooseNewTargets,
                copier: None,
                additional_modifications: Vec::new(),
                starting_loyalty_from_casualty_sacrifice: false,
            },
            vec![],
            ObjectId(10), // source_id = original spell
            PlayerId(0),
        );
        let mut events = Vec::new();

        // Stack is now: [Anguished Unmaking (10), Mentor trigger (11)]
        // copy_spell::resolve should find ObjectId(10) via source_id, not stack.last() (=11)
        resolve(&mut state, &casualty_ability, &mut events).unwrap();

        // Should have entered CopyRetarget (original had targets) with the copy of the spell
        assert!(
            matches!(state.waiting_for, WaitingFor::CopyRetarget { .. }),
            "Expected CopyRetarget but got {:?}",
            state.waiting_for
        );
        // Stack: original + mentor trigger + copy = 3 entries
        assert_eq!(state.stack.len(), 3);
        // The copy should be a copy of Anguished Unmaking (ChangeZone), not the Mentor trigger
        let copy_entry = state.stack.back().unwrap();
        assert!(
            copy_entry
                .ability()
                .is_some_and(|a| matches!(a.effect, Effect::ChangeZone { .. })),
            "Copy should replicate ChangeZone (Anguished Unmaking), not the trigger"
        );
    }

    /// CR 601.2i + CR 603.2 + CR 707.10 (issue #1672): Mendicant Core,
    /// Guidelight — copy the triggering artifact spell even when another
    /// triggered ability sits above it on the stack (Rhystic Study class).
    #[test]
    fn copy_spell_triggering_spell_finds_cast_spell_past_intermediate_trigger() {
        let mut state = GameState::new_two_player(42);
        let cast_spell_id = ObjectId(10);
        let rhystic_trigger_id = ObjectId(11);

        let cast_ability = ResolvedAbility::new(
            Effect::Draw {
                count: crate::types::ability::QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Controller,
            },
            vec![],
            cast_spell_id,
            PlayerId(0),
        );
        push_spell(
            &mut state,
            cast_spell_id,
            CardId(1),
            PlayerId(0),
            "Rhystic Study",
            cast_ability,
            CastingVariant::Normal,
        );

        let rhystic_ability = ResolvedAbility::new(
            Effect::Draw {
                count: crate::types::ability::QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Controller,
            },
            vec![],
            rhystic_trigger_id,
            PlayerId(1),
        );
        push_trigger(
            &mut state,
            rhystic_trigger_id,
            CardId(2),
            PlayerId(1),
            rhystic_ability,
        );

        state.current_trigger_event = Some(GameEvent::SpellCast {
            card_id: CardId(1),
            object_id: cast_spell_id,
            controller: PlayerId(0),
            cast_mana_value: None,
            cast_mana_spent: None,
            cast_incarnation: None,
            linked_exile: Vec::new(),
        });

        let copy_ability = ResolvedAbility::new(
            Effect::CopySpell {
                target: TargetFilter::ParentTarget,
                retarget: CopyRetargetPermission::KeepOriginalTargets,
                copier: None,
                additional_modifications: Vec::new(),
                starting_loyalty_from_casualty_sacrifice: false,
            },
            vec![],
            ObjectId(20),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve(&mut state, &copy_ability, &mut events).unwrap();

        assert_eq!(
            state.stack.len(),
            3,
            "cast spell, rhystic trigger, and copy"
        );
        let copy_entry = state.stack.back().unwrap();
        assert!(
            copy_entry
                .ability()
                .is_some_and(|a| matches!(a.effect, Effect::Draw { .. })),
            "copy should replicate the cast spell, not the Rhystic trigger on top"
        );
    }

    /// CR 601.2i + CR 603.2 + CR 707.10: the real stack resolver sets
    /// `current_trigger_event` from the triggered stack entry before executing
    /// the copy effect, so the copy source must still be the triggering spell
    /// rather than the intervening topmost trigger.
    #[test]
    fn copy_spell_triggering_spell_uses_stack_entry_trigger_event() {
        let mut state = GameState::new_two_player(42);
        let cast_spell_id = ObjectId(10);
        let rhystic_trigger_id = ObjectId(11);
        let copy_trigger_id = ObjectId(12);

        let cast_ability = ResolvedAbility::new(
            Effect::Draw {
                count: crate::types::ability::QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Controller,
            },
            vec![],
            cast_spell_id,
            PlayerId(0),
        );
        push_spell(
            &mut state,
            cast_spell_id,
            CardId(1),
            PlayerId(0),
            "Mendicant artifact spell",
            cast_ability,
            CastingVariant::Normal,
        );

        let rhystic_ability = ResolvedAbility::new(
            Effect::Draw {
                count: crate::types::ability::QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Controller,
            },
            vec![],
            rhystic_trigger_id,
            PlayerId(1),
        );
        push_trigger(
            &mut state,
            rhystic_trigger_id,
            CardId(2),
            PlayerId(1),
            rhystic_ability,
        );

        let copy_ability = ResolvedAbility::new(
            Effect::CopySpell {
                target: TargetFilter::TriggeringSource,
                retarget: CopyRetargetPermission::KeepOriginalTargets,
                copier: None,
                additional_modifications: Vec::new(),
                starting_loyalty_from_casualty_sacrifice: false,
            },
            vec![],
            ObjectId(20),
            PlayerId(0),
        );
        push_trigger_with_event(
            &mut state,
            copy_trigger_id,
            CardId(3),
            PlayerId(0),
            copy_ability,
            Some(GameEvent::SpellCast {
                card_id: CardId(1),
                object_id: cast_spell_id,
                controller: PlayerId(0),
                cast_mana_value: None,
                cast_mana_spent: None,
                cast_incarnation: None,
                linked_exile: Vec::new(),
            }),
        );

        let mut events = Vec::new();
        crate::game::stack::resolve_top(&mut state, &mut events);

        assert_eq!(
            state.stack.len(),
            3,
            "cast spell, rhystic trigger, and copy"
        );
        let copy_entry = state.stack.back().unwrap();
        assert!(
            copy_entry
                .ability()
                .is_some_and(|a| matches!(a.effect, Effect::Draw { .. })),
            "copy should replicate the cast spell, not the Rhystic trigger on top"
        );
        assert!(state.current_trigger_event.is_none());
    }

    /// CR 707.10: "A copy of a spell is controlled by the player under whose
    /// control it was put on the stack." When a `CopySpell` effect carries a
    /// `TargetRef::Player` (the Chain cycle's "That player may copy this
    /// spell"), the copy is controlled by that targeted player — not the
    /// effect's own controller.
    #[test]
    fn copy_spell_with_player_target_is_controlled_by_targeted_player() {
        let mut state = GameState::new_two_player(42);

        // Original spell cast by P0.
        let original_ability = ResolvedAbility::new(
            Effect::Discard {
                count: QuantityExpr::Fixed { value: 2 },
                target: TargetFilter::Player,
                selection: crate::types::ability::CardSelectionMode::Chosen,
                unless_filter: None,
                filter: None,
                min_count: 0,
            },
            vec![TargetRef::Player(PlayerId(1))],
            ObjectId(10),
            PlayerId(0),
        );
        push_spell(
            &mut state,
            ObjectId(10),
            CardId(1),
            PlayerId(0),
            "Chain of Smog",
            original_ability,
            CastingVariant::Normal,
        );

        // The `CopySpell` sub-ability: controller is the caster (P0), but the
        // parent's `TargetRef::Player(P1)` has been propagated onto it.
        let copy_ability = ResolvedAbility::new(
            Effect::CopySpell {
                target: TargetFilter::SelfRef,
                retarget: CopyRetargetPermission::KeepOriginalTargets,
                copier: None,
                additional_modifications: Vec::new(),
                starting_loyalty_from_casualty_sacrifice: false,
            },
            vec![TargetRef::Player(PlayerId(1))],
            ObjectId(10),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve(&mut state, &copy_ability, &mut events).unwrap();

        // CR 707.10: the copy is controlled by the targeted player (P1).
        assert_eq!(state.stack.len(), 2);
        let copy_entry = state.stack.back().unwrap();
        assert_eq!(
            copy_entry.controller,
            PlayerId(1),
            "the copy must be controlled by the targeted player, not the caster"
        );
        let copy_obj = state
            .objects
            .get(&copy_entry.id)
            .expect("the copy has a stack GameObject");
        assert_eq!(copy_obj.controller, PlayerId(1));
        // The cloned resolved ability chain is re-controllered to P1 too.
        assert_eq!(
            copy_entry.ability().map(|a| a.controller),
            Some(PlayerId(1)),
        );
    }

    /// CR 707.10: a `CopySpell` with an `Object` target (Twincast / Gogo —
    /// "copy target spell") is controlled by the effect's own controller; no
    /// `TargetRef::Player` is in scope, so the caster keeps control.
    #[test]
    fn copy_spell_with_object_target_is_controlled_by_effect_controller() {
        let mut state = GameState::new_two_player(42);

        let original_ability = ResolvedAbility::new(
            Effect::DealDamage {
                amount: QuantityExpr::Fixed { value: 3 },
                target: TargetFilter::Any,
                damage_source: None,
                excess: None,
            },
            vec![],
            ObjectId(10),
            PlayerId(1),
        );
        push_spell(
            &mut state,
            ObjectId(10),
            CardId(1),
            PlayerId(1),
            "Lightning Bolt",
            original_ability,
            CastingVariant::Normal,
        );

        // Twincast cast by P0 targeting P1's Bolt on the stack.
        let copy_ability = ResolvedAbility::new(
            Effect::CopySpell {
                target: TargetFilter::Any,
                retarget: CopyRetargetPermission::KeepOriginalTargets,
                copier: None,
                additional_modifications: Vec::new(),
                starting_loyalty_from_casualty_sacrifice: false,
            },
            vec![TargetRef::Object(ObjectId(10))],
            ObjectId(20),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve(&mut state, &copy_ability, &mut events).unwrap();

        let copy_entry = state.stack.back().unwrap();
        assert_eq!(
            copy_entry.controller,
            PlayerId(0),
            "a copy of a targeted spell is controlled by the copier (P0)"
        );
    }

    #[test]
    fn copy_spell_triggering_source_copies_activated_ability_on_stack() {
        let mut state = GameState::new_two_player(42);
        let source_creature = ObjectId(10);
        let magus = ObjectId(20);

        let mut draw_resolved = ResolvedAbility::new(
            Effect::Draw {
                count: QuantityExpr::Ref {
                    qty: QuantityRef::CostXPaid,
                },
                target: TargetFilter::Controller,
            },
            vec![],
            source_creature,
            PlayerId(0),
        );
        draw_resolved.chosen_x = Some(2);

        state.stack.push_back(StackEntry {
            id: ObjectId(100),
            source_id: source_creature,
            controller: PlayerId(0),
            kind: StackEntryKind::ActivatedAbility {
                source_id: source_creature,
                ability: Box::new(draw_resolved),
            },
        });

        state.current_trigger_event = Some(GameEvent::AbilityActivated {
            player_id: PlayerId(0),
            source_id: source_creature,
            kind: crate::types::events::ActivatedAbilityKind::Normal,
            departed_source_lki: None,
            trigger_state: crate::types::events::ActivationTriggerState::Pending,
            stack_entry: Some(ObjectId(100)),
            activation_cost: crate::types::events::BoundActivationCost::Unknown,
            loyalty_counters_removed: None,
        });

        let copy_effect = ResolvedAbility::new(
            Effect::CopySpell {
                target: TargetFilter::TriggeringSource,
                retarget: CopyRetargetPermission::MayChooseNewTargets,
                copier: None,
                additional_modifications: Vec::new(),
                starting_loyalty_from_casualty_sacrifice: false,
            },
            vec![],
            magus,
            PlayerId(0),
        );

        let mut events = Vec::new();
        resolve(&mut state, &copy_effect, &mut events).unwrap();

        assert_eq!(
            state.stack.len(),
            2,
            "copy must remain on stack below the copy"
        );
        let copied = state.stack.back().unwrap().ability().expect("copy entry");
        assert_eq!(
            copied.chosen_x,
            Some(2),
            "activated-ability copies must preserve announced X"
        );
        assert!(
            events
                .iter()
                .any(|event| matches!(event, GameEvent::StackPushed { .. })),
            "copying an activated ability must push a stack entry"
        );
    }

    #[test]
    fn copied_self_transform_captures_the_copy_creation_time() {
        use crate::game::ability_utils::build_resolved_from_def;
        use crate::game::stack::push_to_stack;
        use crate::game::transform::transform_permanent;

        let mut state = GameState::new_two_player(42);
        let mut events = Vec::new();
        crate::game::effects::incubate::resolve(
            &mut state,
            &ResolvedAbility::new(
                Effect::Incubate {
                    count: QuantityExpr::Fixed { value: 1 },
                },
                vec![],
                ObjectId(90),
                PlayerId(0),
            ),
            &mut events,
        )
        .expect("Incubator is created");
        let source_id = *state
            .battlefield
            .iter()
            .find(|id| state.objects[id].name == "Incubator")
            .expect("Incubator on battlefield");
        let definition = state.objects[&source_id]
            .abilities
            .first()
            .expect("Incubator has a transform ability")
            .clone();
        push_to_stack(
            &mut state,
            StackEntry {
                id: ObjectId(100),
                source_id,
                controller: PlayerId(0),
                kind: StackEntryKind::ActivatedAbility {
                    source_id,
                    ability: Box::new(build_resolved_from_def(&definition, source_id, PlayerId(0))),
                },
            },
            &mut events,
        );
        transform_permanent(&mut state, source_id, &mut events)
            .expect("source transforms while the original ability is on the stack");

        let copy_effect = ResolvedAbility::new(
            Effect::CopySpell {
                target: TargetFilter::Any,
                retarget: CopyRetargetPermission::KeepOriginalTargets,
                copier: None,
                additional_modifications: Vec::new(),
                starting_loyalty_from_casualty_sacrifice: false,
            },
            vec![],
            ObjectId(200),
            PlayerId(0),
        );
        resolve(&mut state, &copy_effect, &mut events).expect("transform ability is copied");
        let copy = state.stack.pop_back().expect("copied ability on stack");
        crate::game::effects::transform_effect::resolve(
            &mut state,
            copy.ability().expect("copied transform ability"),
            &mut events,
        )
        .expect("copied transform resolves");

        assert!(
            !state.objects[&source_id].transformed,
            "CR 707.10: the copy is put onto the stack after the intervening transform, so its self-transform instruction must resolve"
        );
        assert_eq!(state.objects[&source_id].transformation_count, 2);
    }

    #[test]
    fn copied_activated_ability_keeps_original_source_for_self_ref_resolution() {
        let mut state = GameState::new_two_player(42);
        let basalt = ObjectId(10);
        let rings = ObjectId(20);
        state.objects.insert(
            basalt,
            GameObject::new(
                basalt,
                CardId(10),
                PlayerId(0),
                "Basalt Monolith".to_string(),
                Zone::Battlefield,
            ),
        );
        state.objects.get_mut(&basalt).unwrap().tapped = true;

        let untap_basalt = ResolvedAbility::new(
            Effect::SetTapState {
                target: TargetFilter::SelfRef,
                scope: EffectScope::Single,
                state: TapStateChange::Untap,
            },
            vec![],
            basalt,
            PlayerId(0),
        );
        state.stack.push_back(StackEntry {
            id: ObjectId(100),
            source_id: basalt,
            controller: PlayerId(0),
            kind: StackEntryKind::ActivatedAbility {
                source_id: basalt,
                ability: Box::new(untap_basalt),
            },
        });
        state.current_trigger_event = Some(GameEvent::AbilityActivated {
            player_id: PlayerId(0),
            source_id: basalt,
            kind: crate::types::events::ActivatedAbilityKind::Normal,
            departed_source_lki: None,
            trigger_state: crate::types::events::ActivationTriggerState::Pending,
            stack_entry: Some(ObjectId(100)),
            activation_cost: crate::types::events::BoundActivationCost::Unknown,
            loyalty_counters_removed: None,
        });

        let copy_effect = ResolvedAbility::new(
            Effect::CopySpell {
                target: TargetFilter::TriggeringSource,
                retarget: CopyRetargetPermission::MayChooseNewTargets,
                copier: None,
                additional_modifications: Vec::new(),
                starting_loyalty_from_casualty_sacrifice: false,
            },
            vec![],
            rings,
            PlayerId(0),
        );

        let mut events = Vec::new();
        resolve(&mut state, &copy_effect, &mut events).unwrap();

        let copy_entry = state.stack.back().expect("copy entry");
        assert_eq!(
            copy_entry.source_id, basalt,
            "CR 707.10b: copied activated abilities keep the original source"
        );
        assert_eq!(
            copy_entry.ability().map(|ability| ability.source_id),
            Some(basalt),
            "SelfRef on the copied ability must still refer to Basalt Monolith"
        );

        crate::game::stack::resolve_top(&mut state, &mut events);

        assert!(
            !state.objects.get(&basalt).unwrap().tapped,
            "the copied untap ability must untap Basalt Monolith"
        );
        assert!(events.iter().any(
            |event| matches!(event, GameEvent::PermanentUntapped { object_id } if *object_id == basalt)
        ));
    }

    #[test]
    fn copy_spell_hydrated_triggering_source_finds_activated_ability_by_permanent_id() {
        let mut state = GameState::new_two_player(42);
        let source_creature = ObjectId(10);
        let magus = ObjectId(20);

        let mut draw_resolved = ResolvedAbility::new(
            Effect::Draw {
                count: QuantityExpr::Ref {
                    qty: QuantityRef::CostXPaid,
                },
                target: TargetFilter::Controller,
            },
            vec![],
            source_creature,
            PlayerId(0),
        );
        draw_resolved.chosen_x = Some(2);

        state.stack.push_back(StackEntry {
            id: ObjectId(100),
            source_id: source_creature,
            controller: PlayerId(0),
            kind: StackEntryKind::ActivatedAbility {
                source_id: source_creature,
                ability: Box::new(draw_resolved),
            },
        });

        state.current_trigger_event = Some(GameEvent::AbilityActivated {
            player_id: PlayerId(0),
            source_id: source_creature,
            kind: crate::types::events::ActivatedAbilityKind::Normal,
            departed_source_lki: None,
            trigger_state: crate::types::events::ActivationTriggerState::Pending,
            stack_entry: Some(ObjectId(100)),
            activation_cost: crate::types::events::BoundActivationCost::Unknown,
            loyalty_counters_removed: None,
        });

        let copy_effect = ResolvedAbility::new(
            Effect::CopySpell {
                target: TargetFilter::TriggeringSource,
                retarget: CopyRetargetPermission::KeepOriginalTargets,
                copier: None,
                additional_modifications: Vec::new(),
                starting_loyalty_from_casualty_sacrifice: false,
            },
            vec![TargetRef::Object(source_creature)],
            magus,
            PlayerId(0),
        );

        let mut events = Vec::new();
        resolve(&mut state, &copy_effect, &mut events).unwrap();

        assert_eq!(state.stack.len(), 2);
        assert!(
            events
                .iter()
                .any(|event| matches!(event, GameEvent::StackPushed { .. })),
            "hydrated TriggeringSource must copy the activated ability on stack"
        );
    }

    /// CR 602.2a + CR 707.10b: an activation trigger's referent is the entry
    /// its event names — here neither the top entry nor the topmost entry of
    /// the same source — its departed record once that entry has left the
    /// stack without resolving, and `Gone` with no record.
    #[test]
    fn triggering_activation_names_the_activations_own_entry() {
        let mut state = GameState::new_two_player(42);
        let source = ObjectId(10);
        let activated = |id| StackEntry {
            id: ObjectId(id),
            source_id: source,
            controller: PlayerId(0),
            kind: StackEntryKind::ActivatedAbility {
                source_id: source,
                ability: Box::new(ResolvedAbility::new(
                    Effect::NoOp,
                    vec![],
                    source,
                    PlayerId(0),
                )),
            },
        };
        state.stack.push_back(activated(100));
        state.stack.push_back(StackEntry {
            id: ObjectId(101),
            source_id: source,
            controller: PlayerId(0),
            kind: StackEntryKind::TriggeredAbility {
                source_id: source,
                ability: Box::new(ResolvedAbility::new(
                    Effect::NoOp,
                    vec![],
                    source,
                    PlayerId(0),
                )),
                condition: None,
                trigger_event: None,
                description: None,
                source_name: String::new(),
                subject_match_count: None,
                damage_total: None,
                die_result: None,
                provenance: None,
            },
        });
        state.stack.push_back(activated(102));
        let activation = |stack_entry| GameEvent::AbilityActivated {
            player_id: PlayerId(0),
            source_id: source,
            kind: crate::types::events::ActivatedAbilityKind::Normal,
            departed_source_lki: None,
            trigger_state: crate::types::events::ActivationTriggerState::Pending,
            stack_entry,
            activation_cost: crate::types::events::BoundActivationCost::Unknown,
            loyalty_counters_removed: None,
        };
        let copy_that_ability = ResolvedAbility::new(
            Effect::CopySpell {
                target: TargetFilter::ParentTarget,
                retarget: CopyRetargetPermission::KeepOriginalTargets,
                copier: None,
                additional_modifications: Vec::new(),
                starting_loyalty_from_casualty_sacrifice: false,
            },
            vec![],
            ObjectId(20),
            PlayerId(0),
        );

        state.current_trigger_event = Some(activation(Some(ObjectId(100))));
        assert!(
            matches!(
                copy_source_entry(&state, &copy_that_ability),
                CopySourceLookup::Source(source) if source.entry.id == ObjectId(100)
            ),
            "the named entry, not the top or a later same-source entry"
        );

        state.current_trigger_event = Some(activation(Some(ObjectId(103))));
        assert!(
            matches!(
                copy_source_entry(&state, &copy_that_ability),
                CopySourceLookup::Gone
            ),
            "a named entry that left the stack with no record is gone, never a same-source sibling"
        );

        // CR 707.10 + CR 113.7a + CR 608.2h: a named entry recorded on its
        // non-resolving departure is copied from that record, with no object.
        state
            .departed_activated_abilities
            .insert(ObjectId(104), activated(104));
        state.current_trigger_event = Some(activation(Some(ObjectId(104))));
        assert!(
            matches!(
                copy_source_entry(&state, &copy_that_ability),
                CopySourceLookup::Source(source)
                    if source.entry.id == ObjectId(104) && source.departed_object.is_none()
            ),
            "a countered activation is copied from its departed record"
        );

        state.current_trigger_event = Some(activation(None));
        assert!(
            crate::game::targeting::triggering_activation(&state).is_none(),
            "an activation that used no stack names no entry"
        );

        state.current_trigger_event = Some(GameEvent::SpellCast {
            controller: PlayerId(0),
            object_id: ObjectId(100),
            card_id: CardId(1),
            cast_mana_value: None,
            cast_mana_spent: None,
            cast_incarnation: None,
            linked_exile: Vec::new(),
        });
        assert!(
            crate::game::targeting::triggering_activation(&state).is_none(),
            "a spell-cast event is not an activation"
        );
    }

    #[test]
    fn uncopyable_activated_ability_on_stack_is_not_copied_through_stack_resolution() {
        let mut state = GameState::new_two_player(42);
        let gogo_id = ObjectId(20);
        let other_id = ObjectId(21);

        let mut gogo_ability = ResolvedAbility::new(
            Effect::CopySpell {
                target: TargetFilter::StackAbility {
                    controller: Some(crate::types::ability::ControllerRef::You),
                    tag: None,
                    kind: None,
                },
                retarget: CopyRetargetPermission::KeepOriginalTargets,
                copier: None,
                additional_modifications: Vec::new(),
                starting_loyalty_from_casualty_sacrifice: false,
            },
            vec![],
            gogo_id,
            PlayerId(0),
        );
        gogo_ability.cant_be_copied = true;

        state.stack.push_back(StackEntry {
            id: ObjectId(40),
            source_id: gogo_id,
            controller: PlayerId(0),
            kind: StackEntryKind::ActivatedAbility {
                source_id: gogo_id,
                ability: Box::new(gogo_ability),
            },
        });

        let copy_gogo = ResolvedAbility::new(
            Effect::CopySpell {
                target: TargetFilter::StackAbility {
                    controller: Some(crate::types::ability::ControllerRef::You),
                    tag: None,
                    kind: None,
                },
                retarget: CopyRetargetPermission::KeepOriginalTargets,
                copier: None,
                additional_modifications: Vec::new(),
                starting_loyalty_from_casualty_sacrifice: false,
            },
            vec![TargetRef::Object(ObjectId(40))],
            other_id,
            PlayerId(0),
        );
        state.stack.push_back(StackEntry {
            id: ObjectId(41),
            source_id: other_id,
            controller: PlayerId(0),
            kind: StackEntryKind::ActivatedAbility {
                source_id: other_id,
                ability: Box::new(copy_gogo),
            },
        });

        let mut events = Vec::new();
        crate::game::stack::resolve_top(&mut state, &mut events);

        assert_eq!(state.stack.len(), 1);
        assert_eq!(state.stack[0].id, ObjectId(40));
        assert!(!events
            .iter()
            .any(|event| matches!(event, GameEvent::StackPushed { .. })));
        assert!(events
            .iter()
            .any(|event| matches!(event, GameEvent::EffectResolved { .. })));
    }

    /// CR 707.10 + CR 207.2c (Magecraft ability word): copying an instant or
    /// sorcery spell fires a `TriggerMode::SpellCastOrCopy` trigger (Magecraft).
    /// Pipeline test: drives the real `copy_spell::resolve` → `process_triggers`
    /// path, not a synthetic `GameEvent`. Fails on `main` (the copy emitted no
    /// cast/copy event, so no trigger was placed).
    #[test]
    fn magecraft_trigger_fires_when_a_sorcery_is_copied() {
        use crate::game::zones::create_object;
        use crate::types::ability::{AbilityDefinition, AbilityKind, TriggerDefinition};
        use crate::types::card_type::CoreType;
        use crate::types::triggers::TriggerMode;

        let mut state = GameState::new_two_player(42);

        // Magecraft permanent on the battlefield controlled by P0.
        let witch_id = create_object(
            &mut state,
            CardId(100),
            PlayerId(0),
            "Sedgemoor Witch".to_string(),
            Zone::Battlefield,
        );
        {
            let witch = state.objects.get_mut(&witch_id).unwrap();
            witch.card_types.core_types.push(CoreType::Creature);
            witch.trigger_definitions.push(
                TriggerDefinition::new(TriggerMode::SpellCastOrCopy)
                    .valid_card(TargetFilter::Any)
                    .execute(AbilityDefinition::new(
                        AbilityKind::Database,
                        Effect::Draw {
                            count: QuantityExpr::Fixed { value: 1 },
                            target: TargetFilter::Controller,
                        },
                    )),
            );
        }

        // A sorcery spell on the stack, controlled by the Magecraft player.
        let sorcery = ResolvedAbility::new(
            Effect::Draw {
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Controller,
            },
            vec![],
            ObjectId(10),
            PlayerId(0),
        );
        push_spell(
            &mut state,
            ObjectId(10),
            CardId(1),
            PlayerId(0),
            "Divination",
            sorcery,
            CastingVariant::Normal,
        );

        // Drive the real copy resolver.
        let copy_ability = ResolvedAbility::new(
            Effect::CopySpell {
                target: TargetFilter::SelfRef,
                retarget: CopyRetargetPermission::KeepOriginalTargets,
                copier: None,
                additional_modifications: Vec::new(),
                starting_loyalty_from_casualty_sacrifice: false,
            },
            vec![],
            ObjectId(10),
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve(&mut state, &copy_ability, &mut events).unwrap();

        // The copy emitted a `SpellCopied` event.
        assert!(
            events
                .iter()
                .any(|e| matches!(e, GameEvent::SpellCopied { .. })),
            "copy resolver must emit SpellCopied"
        );
        // Two spells on the stack plus the Magecraft trigger parked by resolve.
        assert_eq!(state.stack.len(), 3);

        // CR 707.10: the Magecraft trigger landed on the stack.
        let magecraft_triggers = state
            .stack
            .iter()
            .filter(|e| {
                matches!(&e.kind, StackEntryKind::TriggeredAbility { source_id, .. }
                    if *source_id == witch_id)
            })
            .count();
        assert_eq!(
            magecraft_triggers, 1,
            "Magecraft (SpellCastOrCopy) must fire exactly once when a spell is copied"
        );
    }

    /// CR 707.10: "a copy of a spell isn't cast." A `SpellCast`-only trigger
    /// (Prowess-style) must NOT fire when a spell is merely copied. Guards the
    /// discriminator: emitting `SpellCast` for a copy would be rules-incorrect.
    #[test]
    fn spell_cast_only_trigger_does_not_fire_when_a_spell_is_copied() {
        use crate::game::triggers::process_triggers;
        use crate::game::zones::create_object;
        use crate::types::ability::{AbilityDefinition, AbilityKind, TriggerDefinition};
        use crate::types::card_type::CoreType;
        use crate::types::triggers::TriggerMode;

        let mut state = GameState::new_two_player(42);

        // A SpellCast-only observer on the battlefield controlled by P0.
        let observer_id = create_object(
            &mut state,
            CardId(100),
            PlayerId(0),
            "Cast Observer".to_string(),
            Zone::Battlefield,
        );
        {
            let observer = state.objects.get_mut(&observer_id).unwrap();
            observer.card_types.core_types.push(CoreType::Creature);
            observer.trigger_definitions.push(
                TriggerDefinition::new(TriggerMode::SpellCast)
                    .valid_card(TargetFilter::Any)
                    .execute(AbilityDefinition::new(
                        AbilityKind::Database,
                        Effect::Draw {
                            count: QuantityExpr::Fixed { value: 1 },
                            target: TargetFilter::Controller,
                        },
                    )),
            );
        }

        let sorcery = ResolvedAbility::new(
            Effect::Draw {
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Controller,
            },
            vec![],
            ObjectId(10),
            PlayerId(0),
        );
        push_spell(
            &mut state,
            ObjectId(10),
            CardId(1),
            PlayerId(0),
            "Divination",
            sorcery,
            CastingVariant::Normal,
        );

        let copy_ability = ResolvedAbility::new(
            Effect::CopySpell {
                target: TargetFilter::SelfRef,
                retarget: CopyRetargetPermission::KeepOriginalTargets,
                copier: None,
                additional_modifications: Vec::new(),
                starting_loyalty_from_casualty_sacrifice: false,
            },
            vec![],
            ObjectId(10),
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve(&mut state, &copy_ability, &mut events).unwrap();
        process_triggers(&mut state, &events);

        // CR 707.10: no SpellCast-only trigger landed — a copy isn't cast.
        let cast_triggers = state
            .stack
            .iter()
            .filter(|e| {
                matches!(&e.kind, StackEntryKind::TriggeredAbility { source_id, .. }
                    if *source_id == observer_id)
            })
            .count();
        assert_eq!(
            cast_triggers, 0,
            "a SpellCast-only trigger must not fire on a copied (not cast) spell"
        );
    }

    #[test]
    fn copy_targeted_triggered_ability_on_stack_through_stack_resolution() {
        let mut state = GameState::new_two_player(42);
        let hope_id = ObjectId(10);
        let gogo_id = ObjectId(20);
        state.objects.insert(
            hope_id,
            GameObject::new(
                hope_id,
                CardId(10),
                PlayerId(0),
                "Hope Estheim".to_string(),
                Zone::Battlefield,
            ),
        );
        state.objects.insert(
            gogo_id,
            GameObject::new(
                gogo_id,
                CardId(20),
                PlayerId(0),
                "Gogo, Master of Mimicry".to_string(),
                Zone::Battlefield,
            ),
        );

        let hope_trigger_entry = ObjectId(30);
        let hope_trigger = ResolvedAbility::new(
            Effect::Mill {
                count: QuantityExpr::Fixed { value: 2 },
                target: TargetFilter::Typed(
                    crate::types::ability::TypedFilter::default()
                        .controller(crate::types::ability::ControllerRef::Opponent),
                ),
                destination: Zone::Graveyard,
                position: crate::types::ability::LibraryPosition::Top,
            },
            vec![],
            hope_id,
            PlayerId(0),
        );
        state.stack.push_back(StackEntry {
            id: hope_trigger_entry,
            source_id: hope_id,
            controller: PlayerId(0),
            kind: StackEntryKind::TriggeredAbility {
                source_id: hope_id,
                ability: Box::new(hope_trigger),
                condition: None,
                trigger_event: None,
                description: Some("At the beginning of your end step".to_string()),
                source_name: "Hope Estheim".to_string(),
                subject_match_count: None,
                damage_total: None,
                die_result: None,
                provenance: None,
            },
        });
        state.stack.push_back(StackEntry {
            id: ObjectId(31),
            source_id: ObjectId(31),
            controller: PlayerId(1),
            kind: StackEntryKind::TriggeredAbility {
                source_id: ObjectId(31),
                ability: Box::new(ResolvedAbility::new(
                    Effect::Draw {
                        count: QuantityExpr::Fixed { value: 1 },
                        target: TargetFilter::Controller,
                    },
                    vec![],
                    ObjectId(31),
                    PlayerId(1),
                )),
                condition: None,
                trigger_event: None,
                description: Some("Opponent trigger".to_string()),
                source_name: "Opponent Source".to_string(),
                subject_match_count: None,
                damage_total: None,
                die_result: None,
                provenance: None,
            },
        });

        let gogo_entry = ObjectId(40);
        let gogo_target_filter = TargetFilter::StackAbility {
            controller: Some(crate::types::ability::ControllerRef::You),
            tag: None,
            kind: None,
        };
        assert_eq!(
            crate::game::targeting::find_legal_targets(
                &state,
                &gogo_target_filter,
                PlayerId(0),
                gogo_id,
            ),
            vec![TargetRef::Object(hope_trigger_entry)]
        );

        let mut gogo_copy = ResolvedAbility::new(
            Effect::CopySpell {
                target: gogo_target_filter,
                retarget: CopyRetargetPermission::KeepOriginalTargets,
                copier: None,
                additional_modifications: Vec::new(),
                starting_loyalty_from_casualty_sacrifice: false,
            },
            vec![TargetRef::Object(hope_trigger_entry)],
            gogo_id,
            PlayerId(0),
        );
        gogo_copy.repeat_for = Some(QuantityExpr::Fixed { value: 2 });
        state.stack.push_back(StackEntry {
            id: gogo_entry,
            source_id: gogo_id,
            controller: PlayerId(0),
            kind: StackEntryKind::ActivatedAbility {
                source_id: gogo_id,
                ability: Box::new(gogo_copy),
            },
        });

        let mut events = Vec::new();
        crate::game::stack::resolve_top(&mut state, &mut events);

        assert_eq!(state.stack.len(), 4);
        assert_eq!(state.stack[0].id, hope_trigger_entry);
        assert_eq!(state.stack[1].id, ObjectId(31));
        assert!(state.stack.iter().skip(2).all(|entry| matches!(
            &entry.kind,
            StackEntryKind::TriggeredAbility { source_id, .. } if *source_id == hope_id
        )));
        assert!(
            events
                .iter()
                .filter(|event| matches!(event, GameEvent::StackPushed { .. }))
                .count()
                >= 2
        );
    }

    /// Put a Twinning Staff–style permanent (a `CopySpell` replacement with
    /// `Plus { value: 1 }`) onto the battlefield under `controller`.
    fn push_twinning_staff_in_zone(
        state: &mut GameState,
        obj_id: ObjectId,
        controller: PlayerId,
        zone: Zone,
    ) {
        use crate::types::ability::{QuantityModification, ReplacementDefinition};
        use crate::types::replacements::ReplacementEvent;

        let mut obj = GameObject::new(
            obj_id,
            CardId(900),
            controller,
            "Twinning Staff".to_string(),
            zone,
        );
        obj.controller = controller;
        obj.replacement_definitions = vec![ReplacementDefinition::new(ReplacementEvent::CopySpell)
            .quantity_modification(QuantityModification::Plus { value: 1 })]
        .into();
        state.objects.insert(obj_id, obj);
        if zone == Zone::Battlefield {
            state.battlefield.push_back(obj_id);
        }
    }

    /// Put a Twinning Staff-style permanent on the battlefield under `controller`.
    fn push_twinning_staff(state: &mut GameState, obj_id: ObjectId, controller: PlayerId) {
        push_twinning_staff_in_zone(state, obj_id, controller, Zone::Battlefield);
    }

    /// Build a `CopySpell` ability (no targets → copies top of stack) for `controller`.
    fn copy_top_ability(controller: PlayerId) -> ResolvedAbility {
        ResolvedAbility::new(
            Effect::CopySpell {
                target: TargetFilter::Any,
                retarget: CopyRetargetPermission::MayChooseNewTargets,
                copier: None,
                additional_modifications: Vec::new(),
                starting_loyalty_from_casualty_sacrifice: false,
            },
            vec![],
            ObjectId(800),
            controller,
        )
    }

    /// CR 707.10 + CR 614.1a: Twinning Staff turns a single spell copy into two.
    #[test]
    fn copy_count_with_replacements_adds_one_for_twinning_staff() {
        let mut state = GameState::new_two_player(42);
        push_twinning_staff(&mut state, ObjectId(50), PlayerId(0));

        let spell = ResolvedAbility::new(
            Effect::Draw {
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Controller,
            },
            vec![],
            ObjectId(10),
            PlayerId(0),
        );
        push_spell(
            &mut state,
            ObjectId(10),
            CardId(1),
            PlayerId(0),
            "Divination",
            spell,
            CastingVariant::Normal,
        );

        let copy = copy_top_ability(PlayerId(0));
        assert_eq!(copy_count_with_replacements(&state, &copy, 1), 2);
    }

    /// CR 614.1: "If you would copy a spell *one or more times*" — a replacement
    /// effect watches for an event that would happen; when the base copy count is
    /// zero (e.g. a "copy for each X" with X = 0) there is no copy event, so
    /// Twinning Staff must NOT manufacture one.
    #[test]
    fn copy_count_with_replacements_does_not_apply_to_zero_copies() {
        let mut state = GameState::new_two_player(42);
        push_twinning_staff(&mut state, ObjectId(50), PlayerId(0));

        let spell = ResolvedAbility::new(
            Effect::Draw {
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Controller,
            },
            vec![],
            ObjectId(10),
            PlayerId(0),
        );
        push_spell(
            &mut state,
            ObjectId(10),
            CardId(1),
            PlayerId(0),
            "Divination",
            spell,
            CastingVariant::Normal,
        );

        let copy = copy_top_ability(PlayerId(0));
        assert_eq!(copy_count_with_replacements(&state, &copy, 0), 0);
    }

    /// CR 707.10: "If YOU would copy" — only the copying player's Twinning Staff
    /// applies. An opponent's Staff must not modify the count.
    #[test]
    fn copy_count_with_replacements_ignores_opponents_staff() {
        let mut state = GameState::new_two_player(42);
        push_twinning_staff(&mut state, ObjectId(50), PlayerId(1));

        let spell = ResolvedAbility::new(
            Effect::Draw {
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Controller,
            },
            vec![],
            ObjectId(10),
            PlayerId(0),
        );
        push_spell(
            &mut state,
            ObjectId(10),
            CardId(1),
            PlayerId(0),
            "Divination",
            spell,
            CastingVariant::Normal,
        );

        let copy = copy_top_ability(PlayerId(0));
        assert_eq!(copy_count_with_replacements(&state, &copy, 1), 1);
    }

    /// CR 113.6: Twinning Staff's static replacement functions only while the
    /// permanent is on the battlefield. The copy-count hook must not treat a card
    /// in a hidden or non-battlefield zone as an active replacement source.
    #[test]
    fn copy_count_with_replacements_ignores_staff_in_hand() {
        let mut state = GameState::new_two_player(42);
        push_twinning_staff_in_zone(&mut state, ObjectId(50), PlayerId(0), Zone::Hand);

        let spell = ResolvedAbility::new(
            Effect::Draw {
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Controller,
            },
            vec![],
            ObjectId(10),
            PlayerId(0),
        );
        push_spell(
            &mut state,
            ObjectId(10),
            CardId(1),
            PlayerId(0),
            "Divination",
            spell,
            CastingVariant::Normal,
        );

        let copy = copy_top_ability(PlayerId(0));
        assert_eq!(copy_count_with_replacements(&state, &copy, 1), 1);
    }

    /// CR 707.10: Copying an *ability* (not a spell) is unaffected by Twinning
    /// Staff. With only a triggered ability on the stack, the count is unchanged.
    #[test]
    fn copy_count_with_replacements_excludes_ability_copies() {
        let mut state = GameState::new_two_player(42);
        push_twinning_staff(&mut state, ObjectId(50), PlayerId(0));

        let trigger = ResolvedAbility::new(
            Effect::Draw {
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Controller,
            },
            vec![],
            ObjectId(11),
            PlayerId(0),
        );
        push_trigger(&mut state, ObjectId(11), CardId(2), PlayerId(0), trigger);

        let copy = copy_top_ability(PlayerId(0));
        assert_eq!(copy_count_with_replacements(&state, &copy, 1), 1);
    }

    fn spell_cast_event(object_id: ObjectId, controller: PlayerId) -> GameEvent {
        GameEvent::SpellCast {
            card_id: CardId(1),
            object_id,
            controller,
            cast_mana_value: None,
            cast_mana_spent: None,
            cast_incarnation: None,
            linked_exile: Vec::new(),
        }
    }

    /// The copy instruction, or the one instruction, of a printed card's full
    /// Oracle text.
    fn printed_instruction(name: &str, core_type: &str, text: &str) -> AbilityDefinition {
        let parsed =
            crate::parser::parse_oracle_text(text, name, &[], &[core_type.to_string()], &[]);
        let definition = parsed
            .triggers
            .iter()
            .filter_map(|trigger| trigger.execute.as_deref())
            .find(|def| matches!(&*def.effect, Effect::CopySpell { .. }))
            .or_else(|| parsed.abilities.first())
            .expect("the printed instruction");
        definition.clone()
    }

    /// CR 608.2h: a parked repetition of a plain copy instruction gets its
    /// ability's trigger event back. Any other parked node, or one that already
    /// has an event, leaves the state alone.
    #[test]
    fn only_a_plain_parked_copy_gets_the_trigger_event_back() {
        use crate::database::synthesis::{
            gravestorm_copy_ability_definition, replicate_copy_ability_definition,
        };

        let resolved =
            |def: &AbilityDefinition| build_resolved_from_def(def, ObjectId(10), PlayerId(0));
        // Bitter Ordeal's gravestorm copy and Shattering Spree's replicate copy,
        // as synthesized for those keywords.
        let plain = resolved(&gravestorm_copy_ability_definition());
        let conditional = resolved(&replicate_copy_ability_definition());
        assert!(conditional.condition.is_some());
        let with_sub = resolved(&printed_instruction(
            "Fin Fang Foom",
            "Creature",
            "Flying\n\
             Whenever you cast an instant or sorcery spell that targets an artifact or land, \
             copy that spell. You may choose new targets for the copy. \
             Put two +1/+1 counters on Fin Fang Foom.",
        ));
        assert!(matches!(with_sub.effect, Effect::CopySpell { .. }));
        assert!(with_sub.condition.is_none());
        assert!(matches!(
            with_sub.sub_ability.as_deref().map(|sub| &sub.effect),
            Some(Effect::PutCounter { .. })
        ));
        let not_a_copy = resolved(&printed_instruction(
            "Unsummon",
            "Instant",
            "Return target creature to its owner's hand.",
        ));
        assert!(not_a_copy.sub_ability.is_none() && not_a_copy.condition.is_none());
        // SYNTHETIC: Gandalf, Westward Voyager prints a copy instruction with an
        // "Otherwise" branch, but the parser leaves that branch unimplemented, so
        // no parsed card reaches this guard yet. Bitter Ordeal's copy is given
        // Unsummon's instruction as the branch instead.
        let mut with_else = plain.clone();
        with_else.else_ability = Some(Box::new(not_a_copy.clone()));

        let event = spell_cast_event(ObjectId(10), PlayerId(0));
        let mut state = GameState::new_two_player(42);
        push_trigger_with_event(
            &mut state,
            ObjectId(20),
            CardId(2),
            PlayerId(0),
            plain.clone(),
            Some(event.clone()),
        );
        state.resolving_stack_entry = state.stack.pop_back();

        let snapshot = push_plain_copy_trigger_context(&mut state, &plain)
            .expect("a plain copy gets the event back");
        assert_eq!(state.current_trigger_event, Some(event.clone()));
        assert_eq!(state.current_trigger_events, [event]);
        crate::game::triggers::restore_trigger_event_context(&mut state, snapshot);
        assert_eq!(state.current_trigger_event, None);
        assert!(state.current_trigger_events.is_empty());

        for (label, parked) in [
            ("condition", &conditional),
            ("sub_ability", &with_sub),
            ("else_ability", &with_else),
            ("not a copy", &not_a_copy),
        ] {
            assert!(
                push_plain_copy_trigger_context(&mut state, parked).is_none(),
                "{label}"
            );
            assert_eq!(state.current_trigger_event, None, "{label}");
        }

        let current = spell_cast_event(ObjectId(11), PlayerId(1));
        state.current_trigger_event = Some(current.clone());
        assert!(push_plain_copy_trigger_context(&mut state, &plain).is_none());
        assert_eq!(state.current_trigger_event, Some(current));
    }

    /// CR 707.10 + CR 614.5: Regression — copying a *targeted* spell with
    /// Twinning Staff must make exactly TWO copies, not a runaway. A replacement
    /// effect gets only one opportunity to affect an event (CR 614.5). Each copy
    /// pauses on `CopyRetarget` and the drain driver resumes the next iteration;
    /// without the `copy_count_status` guard, every resumed iteration
    /// re-applied the +1 bonus and the loop exploded into dozens of copies (the
    /// in-game "stuck in a loop" report).
    #[test]
    fn twinning_staff_targeted_copy_does_not_runaway() {
        use crate::types::card_type::CoreType;

        let mut state = GameState::new_two_player(42);
        push_twinning_staff(&mut state, ObjectId(50), PlayerId(0));

        // A creature for the copied spell to target.
        let mut bear = GameObject::new(
            ObjectId(60),
            CardId(5),
            PlayerId(1),
            "Bear".to_string(),
            Zone::Battlefield,
        );
        bear.card_types.core_types.push(CoreType::Creature);
        state.objects.insert(ObjectId(60), bear);

        // A targeted instant on the stack (Lightning Bolt-style), controlled by P0.
        let spell = ResolvedAbility::new(
            Effect::DealDamage {
                amount: QuantityExpr::Fixed { value: 3 },
                target: TargetFilter::Any,
                damage_source: None,
                excess: None,
            },
            vec![TargetRef::Object(ObjectId(60))],
            ObjectId(10),
            PlayerId(0),
        );
        push_spell(
            &mut state,
            ObjectId(10),
            CardId(1),
            PlayerId(0),
            "Lightning Bolt",
            spell,
            CastingVariant::Normal,
        );

        // Resolve a "copy target spell, you may choose new targets" effect.
        let copy = ResolvedAbility::new(
            Effect::CopySpell {
                target: TargetFilter::Any,
                retarget: CopyRetargetPermission::MayChooseNewTargets,
                copier: None,
                additional_modifications: Vec::new(),
                starting_loyalty_from_casualty_sacrifice: false,
            },
            vec![],
            ObjectId(70),
            PlayerId(0),
        );
        let mut events = Vec::new();
        let _ = crate::game::effects::resolve_ability_chain(&mut state, &copy, &mut events, 0);

        // Drive each per-copy retarget pause to completion (keep current targets).
        let mut guard = 0;
        while let WaitingFor::CopyRetarget { player, .. } = state.waiting_for.clone() {
            guard += 1;
            assert!(
                guard < 12,
                "runaway copy loop: the copy_count_status guard failed to stop re-expansion"
            );
            state.waiting_for = WaitingFor::Priority { player };
            state.priority_player = player;
            crate::game::effects::drain_pending_continuation(&mut state, &mut events);
        }

        // Exactly two spell copies (base 1 + Twinning Staff's additional 1).
        let copies = state
            .objects
            .values()
            .filter(|o| o.is_token && o.zone == Zone::Stack)
            .count();
        assert_eq!(
            copies, 2,
            "Twinning Staff must make exactly one extra copy (2 total), got {copies}"
        );
    }

    #[test]
    fn automatic_copy_retarget_captures_iteration_member_incarnation() {
        fn resolve_zone_change(
            state: &mut GameState,
            object_id: ObjectId,
            origin: Zone,
            destination: Zone,
            events: &mut Vec<GameEvent>,
        ) {
            let ability = ResolvedAbility::new(
                Effect::ChangeZone {
                    actor: crate::types::ability::LibraryInstructionActor::Controller,
                    library_shuffle: Default::default(),
                    origin: Some(origin),
                    destination,
                    target: TargetFilter::Any,
                    owner_library: false,
                    enter_transformed: false,
                    enters_under: None,
                    enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                    enters_attacking: false,
                    up_to: false,
                    enter_with_counters: vec![],
                    conditional_enter_with_counters: vec![],
                    face_down_profile: None,
                    enters_modified_if: None,
                },
                vec![TargetRef::Object(object_id)],
                ObjectId(20),
                PlayerId(0),
            );
            crate::game::effects::resolve_ability_chain(state, &ability, events, 0)
                .expect("production ChangeZone must resolve");
        }

        let mut state = GameState::new_two_player(42);
        let original_target = ObjectId(60);
        let iteration_member = ObjectId(61);
        let mut original_target_object = GameObject::new(
            original_target,
            CardId(5),
            PlayerId(1),
            "Original Target".to_string(),
            Zone::Battlefield,
        );
        original_target_object
            .card_types
            .core_types
            .push(CoreType::Creature);
        state
            .objects
            .insert(original_target, original_target_object);
        let mut iteration_member_object = GameObject::new(
            iteration_member,
            CardId(6),
            PlayerId(1),
            "Iteration Member".to_string(),
            Zone::Battlefield,
        );
        iteration_member_object
            .card_types
            .core_types
            .push(CoreType::Creature);
        state
            .objects
            .insert(iteration_member, iteration_member_object);
        state
            .battlefield
            .extend([original_target, iteration_member]);

        let mut original_spell = ResolvedAbility::new(
            Effect::Destroy {
                target: TargetFilter::Typed(crate::types::ability::TypedFilter {
                    type_filters: vec![crate::types::ability::TypeFilter::Creature],
                    controller: None,
                    properties: vec![],
                }),
                cant_regenerate: false,
            },
            vec![TargetRef::Object(original_target)],
            ObjectId(10),
            PlayerId(0),
        );
        original_spell.capture_target_incarnations_recursive(&state);
        push_spell(
            &mut state,
            ObjectId(10),
            CardId(1),
            PlayerId(0),
            "Destroy Spell",
            original_spell,
            CastingVariant::Normal,
        );

        let mut copy = ResolvedAbility::new(
            Effect::CopySpell {
                target: TargetFilter::Any,
                retarget: CopyRetargetPermission::RetargetEachCopyToIterationMember,
                copier: None,
                additional_modifications: Vec::new(),
                starting_loyalty_from_casualty_sacrifice: false,
            },
            vec![TargetRef::Object(iteration_member)],
            ObjectId(20),
            PlayerId(0),
        );
        copy.target_incarnations = vec![ObjectIncarnationRef::from_object(
            state.objects.get(&iteration_member).unwrap(),
        )];
        state.current_trigger_event = Some(GameEvent::SpellCast {
            card_id: CardId(1),
            object_id: ObjectId(10),
            controller: PlayerId(0),
            cast_mana_value: None,
            cast_mana_spent: None,
            cast_incarnation: None,
            linked_exile: Vec::new(),
        });
        let mut events = Vec::new();
        resolve(&mut state, &copy, &mut events).expect("automatic copy must resolve");

        assert_eq!(state.stack.len(), 2);
        let copied_ability = state
            .stack
            .back()
            .and_then(|entry| entry.ability())
            .expect("automatic copy must be on the stack");
        assert_eq!(
            copied_ability.targets,
            vec![TargetRef::Object(iteration_member)]
        );
        assert!(
            copied_ability.target_occurrence_is_current(0, &state),
            "automatic retarget must capture the iteration member incarnation"
        );

        resolve_zone_change(
            &mut state,
            iteration_member,
            Zone::Battlefield,
            Zone::Graveyard,
            &mut events,
        );
        resolve_zone_change(
            &mut state,
            iteration_member,
            Zone::Graveyard,
            Zone::Battlefield,
            &mut events,
        );
        assert_eq!(
            state.objects.get(&iteration_member).unwrap().zone,
            Zone::Battlefield,
            "iteration member must return to the battlefield before copy resolution"
        );
        let copied_ability = state
            .stack
            .back()
            .and_then(|entry| entry.ability())
            .cloned()
            .expect("automatic copy ability must remain on the stack");
        assert!(
            !copied_ability.target_occurrence_is_current(0, &state),
            "returned iteration member must no longer match the captured copy target pin"
        );
        crate::game::stack::resolve_top(&mut state, &mut events);

        assert_eq!(
            state.objects.get(&iteration_member).unwrap().zone,
            Zone::Battlefield,
            "automatic copy must not affect a returned iteration-member incarnation"
        );
    }

    /// Twinning Staff's ruling grants new-target permission for the replacement-
    /// added copy even if the original copy effect keeps targets unchanged.
    #[test]
    fn twinning_staff_added_copy_can_retarget_when_base_copy_cannot() {
        use crate::types::card_type::CoreType;

        let mut state = GameState::new_two_player(42);
        push_twinning_staff(&mut state, ObjectId(50), PlayerId(0));

        let mut bear = GameObject::new(
            ObjectId(60),
            CardId(5),
            PlayerId(1),
            "Bear".to_string(),
            Zone::Battlefield,
        );
        bear.card_types.core_types.push(CoreType::Creature);
        state.objects.insert(ObjectId(60), bear);

        let spell = ResolvedAbility::new(
            Effect::DealDamage {
                amount: QuantityExpr::Fixed { value: 3 },
                target: TargetFilter::Any,
                damage_source: None,
                excess: None,
            },
            vec![TargetRef::Object(ObjectId(60))],
            ObjectId(10),
            PlayerId(0),
        );
        push_spell(
            &mut state,
            ObjectId(10),
            CardId(1),
            PlayerId(0),
            "Lightning Bolt",
            spell,
            CastingVariant::Normal,
        );

        let copy = ResolvedAbility::new(
            Effect::CopySpell {
                target: TargetFilter::Any,
                retarget: CopyRetargetPermission::KeepOriginalTargets,
                copier: None,
                additional_modifications: Vec::new(),
                starting_loyalty_from_casualty_sacrifice: false,
            },
            vec![],
            ObjectId(70),
            PlayerId(0),
        );
        let mut events = Vec::new();
        let _ = crate::game::effects::resolve_ability_chain(&mut state, &copy, &mut events, 0);

        assert!(
            matches!(state.waiting_for, WaitingFor::CopyRetarget { .. }),
            "replacement-added copy must allow new targets"
        );
        let copies = state
            .objects
            .values()
            .filter(|o| o.is_token && o.zone == Zone::Stack)
            .count();
        assert_eq!(copies, 2);
    }

    /// CR 707.10 + CR 702.153a (issue #1159): Isochron Scepter copies an
    /// imprinted instant from exile via `TrackedSet`, not the top of stack.
    #[test]
    fn copy_spell_tracked_set_copies_exiled_imprint_not_top_of_stack() {
        let mut state = GameState::new_two_player(42);
        let scepter_id = ObjectId(5);
        let imprint_id = ObjectId(10);
        let decoy_spell_id = ObjectId(20);

        let imprint_spell = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::DealDamage {
                amount: QuantityExpr::Fixed { value: 2 },
                target: TargetFilter::Any,
                damage_source: None,
                excess: None,
            },
        );
        let mut imprint_obj = GameObject::new(
            imprint_id,
            CardId(1),
            PlayerId(0),
            "Shock".to_string(),
            Zone::Exile,
        );
        imprint_obj.abilities = std::sync::Arc::new(vec![imprint_spell]);
        state.objects.insert(imprint_id, imprint_obj);

        state
            .tracked_object_sets
            .insert(TrackedSetId(0), vec![imprint_id]);

        let decoy_ability = ResolvedAbility::new(
            Effect::Draw {
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Controller,
            },
            vec![],
            decoy_spell_id,
            PlayerId(0),
        );
        push_spell(
            &mut state,
            decoy_spell_id,
            CardId(2),
            PlayerId(0),
            "Divination",
            decoy_ability,
            CastingVariant::Normal,
        );

        let copy_ability = ResolvedAbility::new(
            Effect::CopySpell {
                target: TargetFilter::TrackedSet {
                    id: TrackedSetId(0),
                },
                retarget: CopyRetargetPermission::KeepOriginalTargets,
                copier: None,
                additional_modifications: vec![],
                starting_loyalty_from_casualty_sacrifice: false,
            },
            vec![],
            scepter_id,
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve(&mut state, &copy_ability, &mut events).unwrap();

        assert_eq!(state.stack.len(), 2, "decoy plus imprint copy");
        let copy_entry = state.stack.back().unwrap();
        assert!(
            copy_entry
                .ability()
                .is_some_and(|a| matches!(a.effect, Effect::DealDamage { .. })),
            "copy must replicate the exiled imprint, not the decoy draw spell"
        );
    }

    /// CR 707.10 + CR 702.153a: tracked-set copying is an exiled-card source
    /// selector, so an invalid tracked object must not fall through to the top
    /// stack entry and copy an unrelated spell.
    #[test]
    fn copy_spell_tracked_set_without_spell_ability_does_not_fallback_to_stack_top() {
        let mut state = GameState::new_two_player(42);
        let scepter_id = ObjectId(5);
        let imprint_id = ObjectId(10);
        let decoy_spell_id = ObjectId(20);

        let non_spell_ability = AbilityDefinition::new(
            AbilityKind::Activated,
            Effect::Draw {
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Controller,
            },
        );
        let mut imprint_obj = GameObject::new(
            imprint_id,
            CardId(1),
            PlayerId(0),
            "Activated Imprint".to_string(),
            Zone::Exile,
        );
        imprint_obj.abilities = std::sync::Arc::new(vec![non_spell_ability]);
        state.objects.insert(imprint_id, imprint_obj);
        state
            .tracked_object_sets
            .insert(TrackedSetId(0), vec![imprint_id]);

        let decoy_ability = ResolvedAbility::new(
            Effect::Draw {
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Controller,
            },
            vec![],
            decoy_spell_id,
            PlayerId(0),
        );
        push_spell(
            &mut state,
            decoy_spell_id,
            CardId(2),
            PlayerId(0),
            "Divination",
            decoy_ability,
            CastingVariant::Normal,
        );

        let copy_ability = ResolvedAbility::new(
            Effect::CopySpell {
                target: TargetFilter::TrackedSet {
                    id: TrackedSetId(0),
                },
                retarget: CopyRetargetPermission::KeepOriginalTargets,
                copier: None,
                additional_modifications: vec![],
                starting_loyalty_from_casualty_sacrifice: false,
            },
            vec![],
            scepter_id,
            PlayerId(0),
        );
        let mut events = Vec::new();

        assert!(
            resolve(&mut state, &copy_ability, &mut events).is_err(),
            "invalid tracked imprint must not copy the unrelated top stack spell"
        );
        assert_eq!(state.stack.len(), 1, "only the decoy spell remains");
        assert!(!events
            .iter()
            .any(|event| matches!(event, GameEvent::StackPushed { .. })));
    }

    /// CR 702.153a + CR 306.5b: Ob Nixilis Casualty copies stamp starting
    /// loyalty on the entering face (not live counters) so ETB seeding survives
    /// the stack → battlefield zone change.
    #[test]
    fn casualty_planeswalker_copy_enters_with_sacrifice_power_loyalty() {
        use crate::game::game_object::GameObject;
        use crate::game::stack::resolve_top;
        use crate::types::ability::CostPaidObjectSnapshot;
        use crate::types::card_type::{CardType, CoreType, Supertype};
        use crate::types::counter::CounterType;
        use crate::types::game_state::LKISnapshot;

        let mut state = GameState::new_two_player(42);
        let mut original = ResolvedAbility::new(
            Effect::GenericEffect {
                static_abilities: vec![],
                duration: None,
                target: None,
                end_cost: None,
            },
            vec![],
            ObjectId(10),
            PlayerId(0),
        );
        original.cost_paid_object = Some(CostPaidObjectSnapshot {
            resolution_read_zone: None,
            cost_origin: Default::default(),
            object_id: ObjectId(99),
            lki: LKISnapshot {
                name: "Sacrifice".to_string(),
                token_image_ref: None,
                power: (Some(4)).into(),
                toughness: (Some(4)).into(),
                base_power: (Some(4)).into(),
                base_toughness: (Some(4)).into(),
                mana_value: 4,
                controller: PlayerId(0),
                owner: PlayerId(0),
                card_types: vec![CoreType::Creature],
                subtypes: vec![],
                supertypes: vec![],
                keywords: vec![],
                colors: vec![],
                chosen_attributes: vec![],
                counters: Default::default(),
                tapped: false,
                is_suspected: false,
                was_prepared: false,
                ring_bearer_of: None,
                attachments: Vec::new(),
                produceable_mana_types: Vec::new(),
                intensity: 0,
            },
            incarnation: 0,
        });

        let mut obj = GameObject::new(
            ObjectId(10),
            CardId(1),
            PlayerId(0),
            "Ob Nixilis, the Adversary".to_string(),
            Zone::Stack,
        );
        obj.card_types = CardType {
            supertypes: vec![Supertype::Legendary],
            core_types: vec![CoreType::Planeswalker],
            subtypes: vec!["Nixilis".to_string()],
        };
        obj.base_loyalty = Some(3);
        obj.set_loyalty(Some(3));
        state.objects.insert(ObjectId(10), obj);
        state.stack.push_back(StackEntry {
            id: ObjectId(10),
            source_id: ObjectId(10),
            controller: PlayerId(0),
            kind: StackEntryKind::Spell {
                card_id: CardId(1),
                ability: Some(Box::new(original)),
                casting_variant: CastingVariant::Normal,
                actual_mana_spent: 0,
            },
        });

        let copy_ability = ResolvedAbility::new(
            Effect::CopySpell {
                target: TargetFilter::SelfRef,
                retarget: CopyRetargetPermission::KeepOriginalTargets,
                copier: None,
                additional_modifications: vec![ContinuousModification::RemoveSupertype {
                    supertype: Supertype::Legendary,
                }],
                starting_loyalty_from_casualty_sacrifice: true,
            },
            vec![],
            ObjectId(10),
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve(&mut state, &copy_ability, &mut events).unwrap();

        let copy_id = state.stack.back().unwrap().id;
        resolve_top(&mut state, &mut events);

        let copy = state.objects.get(&copy_id).expect("copy permanent");
        assert_eq!(copy.zone, Zone::Battlefield);
        assert!(
            !copy.card_types.supertypes.contains(&Supertype::Legendary),
            "Casualty copy must not be legendary"
        );
        assert_eq!(copy.loyalty(Reader::Outside), Some(4));
        assert_eq!(
            copy.counters(Reader::Outside)
                .get(&CounterType::Loyalty)
                .copied(),
            Some(4),
            "ETB must seed loyalty counters from the stamped entering face"
        );
    }

    /// CR 707.10 + CR 607.2a (#5576 Saruman of Many Colors): a same-chain
    /// plain-targeted `ChangeZone{Exile}` feeding "Copy the exiled card" now
    /// binds the copy to `ExiledBySource`. End-to-end, the exile step publishes
    /// an `ExileLink` (`should_track_exiled_by_source` sees the `ExiledBySource`
    /// consumer) and the copy replicates the just-exiled card. Before the parser
    /// fix the copy bound `TrackedSet(0)`, which a plain-targeted exile never
    /// publishes — `copy_source_from_tracked_set` fell back to a global scan and,
    /// with none present, copied nothing. Driven through the real parser so a
    /// revert of the routing flips the copy target back and this fails.
    #[test]
    fn copy_the_exiled_card_after_targeted_graveyard_exile_copies_that_card() {
        use crate::game::ability_utils::build_resolved_from_def_with_targets;
        use crate::parser::oracle_effect::parse_effect_chain;
        use crate::types::ability::{AbilityDefinition, AbilityKind};
        use crate::types::card_type::CoreType;

        let mut state = GameState::new_two_player(42);
        let source_id = ObjectId(5);
        state.objects.insert(
            source_id,
            GameObject::new(
                source_id,
                CardId(99),
                PlayerId(0),
                "Saruman of Many Colors".to_string(),
                Zone::Battlefield,
            ),
        );

        // An instant card in the OPPONENT's graveyard — the exile+copy target.
        let target_card = ObjectId(10);
        let mut gy = GameObject::new(
            target_card,
            CardId(1),
            PlayerId(1),
            "Shock".to_string(),
            Zone::Graveyard,
        );
        gy.card_types.core_types.push(CoreType::Instant);
        gy.abilities = std::sync::Arc::new(vec![AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::DealDamage {
                amount: QuantityExpr::Fixed { value: 2 },
                target: TargetFilter::Any,
                damage_source: None,
                excess: None,
            },
        )]);
        state.objects.insert(target_card, gy);

        // Real parser output for the same-chain "exile target … Copy the exiled
        // card" class: ChangeZone{Graveyard→Exile} → CopySpell{ExiledBySource}.
        let def = parse_effect_chain(
            "Exile target instant card from an opponent's graveyard. Copy the exiled card.",
            AbilityKind::Activated,
        );
        let resolved = build_resolved_from_def_with_targets(
            &def,
            source_id,
            PlayerId(0),
            vec![TargetRef::Object(target_card)],
        );
        let mut events = Vec::new();
        crate::game::effects::resolve_ability_chain(&mut state, &resolved, &mut events, 0).unwrap();

        assert_eq!(
            state.objects[&target_card].zone,
            Zone::Exile,
            "the targeted graveyard card must be exiled"
        );
        // A copy of THAT card (its DealDamage spell) is on the stack — a distinct
        // object from the exiled original.
        let copy = state.stack.iter().find_map(|e| {
            let a = e.ability()?;
            (e.id != target_card && matches!(a.effect, Effect::DealDamage { .. })).then_some(e.id)
        });
        assert!(
            copy.is_some(),
            "a copy of the exiled instant must be on the stack (ExiledBySource read), \
             got stack of {} entries",
            state.stack.len()
        );
    }

    /// CR 707.12 + CR 608.2c: "Copy the exiled card. … cast the copy" makes a copy although
    /// nothing goes onto the stack, and makes none once the card has left exile.
    #[test]
    fn a_copy_made_in_exile_counts_as_a_performed_copy() {
        use crate::game::effects::mandatory_parent_effect_performed;
        use crate::types::ability::{CardPlayMode, CastFromZoneDriver};
        use crate::types::game_state::{ExileLink, ExileLinkKind};

        let source_id = ObjectId(5);
        let card_id = ObjectId(10);
        let mut copy_ability = ResolvedAbility::new(
            Effect::CopySpell {
                target: TargetFilter::ExiledBySource,
                retarget: CopyRetargetPermission::KeepOriginalTargets,
                copier: None,
                additional_modifications: vec![],
                starting_loyalty_from_casualty_sacrifice: false,
            },
            vec![],
            source_id,
            PlayerId(0),
        );
        copy_ability.sub_ability = Some(Box::new(ResolvedAbility::new(
            Effect::CastFromZone {
                target: TargetFilter::ParentTarget,
                without_paying_mana_cost: true,
                mode: CardPlayMode::Cast,
                cast_transformed: false,
                alt_ability_cost: None,
                constraint: None,
                duration: None,
                driver: CastFromZoneDriver::DuringResolution,
                mana_spend_permission: None,
                additional_cost: None,
                cast_cost_modifier: None,
            },
            vec![],
            source_id,
            PlayerId(0),
        )));

        for (zone, made) in [(Zone::Exile, true), (Zone::Graveyard, false)] {
            let mut state = GameState::new_two_player(42);
            let mut card = GameObject::new(
                card_id,
                CardId(1),
                PlayerId(0),
                "Divination".to_string(),
                zone,
            );
            card.card_types.core_types.push(CoreType::Sorcery);
            card.abilities = std::sync::Arc::new(vec![AbilityDefinition::new(
                AbilityKind::Spell,
                Effect::Draw {
                    count: QuantityExpr::Fixed { value: 2 },
                    target: TargetFilter::Controller,
                },
            )]);
            state.objects.insert(card_id, card);
            state.exile_links.push(ExileLink {
                source_id,
                exiled_id: card_id,
                kind: ExileLinkKind::TrackedBySource,
                supplier: None,
            });

            let mut events = Vec::new();
            assert_eq!(
                resolve(&mut state, &copy_ability, &mut events).is_ok(),
                made
            );

            assert!(state.stack.is_empty());
            assert_eq!(exiled_card_copies(&events).count(), usize::from(made));
            assert_eq!(
                mandatory_parent_effect_performed(&copy_ability.effect, &events),
                made,
                "card in {zone:?}: {events:?}"
            );
        }
    }

    /// CR 707.12 + CR 608.2c: "Copy it. You may cast the copy." with no card to copy makes no copy.
    /// It doesn't copy the spell on the stack instead (Kaervek, the Punisher above the spell that
    /// committed the crime).
    #[test]
    fn no_card_to_copy_leaves_the_stack_alone() {
        use crate::types::ability::{CardPlayMode, CastFromZoneDriver, SubAbilityLink};

        let source_id = ObjectId(5);
        let card_id = ObjectId(10);
        let copy_ability = |targets| {
            let mut gain_life = ResolvedAbility::new(
                Effect::GainLife {
                    amount: QuantityExpr::Fixed { value: 1 },
                    player: TargetFilter::Controller,
                },
                vec![],
                source_id,
                PlayerId(0),
            );
            gain_life.sub_link = SubAbilityLink::SequentialSibling;
            ResolvedAbility::new(
                Effect::CopySpell {
                    target: TargetFilter::ParentTarget,
                    retarget: CopyRetargetPermission::KeepOriginalTargets,
                    copier: None,
                    additional_modifications: vec![],
                    starting_loyalty_from_casualty_sacrifice: false,
                },
                targets,
                source_id,
                PlayerId(0),
            )
            .sub_ability(
                ResolvedAbility::new(
                    Effect::CastFromZone {
                        target: TargetFilter::ParentTarget,
                        without_paying_mana_cost: false,
                        mode: CardPlayMode::Cast,
                        cast_transformed: false,
                        alt_ability_cost: None,
                        constraint: None,
                        duration: None,
                        driver: CastFromZoneDriver::DuringResolution,
                        mana_spend_permission: None,
                        additional_cost: None,
                        cast_cost_modifier: None,
                    },
                    vec![],
                    source_id,
                    PlayerId(0),
                )
                .sub_ability(gain_life),
            )
        };

        let card_target = vec![TargetRef::Object(card_id)];
        for (targets, zone, has_left, made) in [
            (vec![], Zone::Exile, false, 0),
            (card_target.clone(), Zone::Graveyard, false, 0),
            // CR 800.4d: the copy would be owned by a player who has left the game.
            (card_target.clone(), Zone::Exile, true, 0),
            (card_target, Zone::Exile, false, 1),
        ] {
            let mut state = GameState::new_two_player(42);
            state.players[0].is_eliminated = has_left;
            push_spell(
                &mut state,
                ObjectId(20),
                CardId(2),
                PlayerId(0),
                "Lightning Bolt",
                ResolvedAbility::new(
                    Effect::DealDamage {
                        amount: QuantityExpr::Fixed { value: 3 },
                        target: TargetFilter::Any,
                        damage_source: None,
                        excess: None,
                    },
                    vec![TargetRef::Player(PlayerId(1))],
                    ObjectId(20),
                    PlayerId(0),
                ),
                CastingVariant::Normal,
            );
            let mut card = GameObject::new(
                card_id,
                CardId(1),
                PlayerId(0),
                "Divination".to_string(),
                zone,
            );
            card.card_types.core_types.push(CoreType::Sorcery);
            card.abilities = std::sync::Arc::new(vec![AbilityDefinition::new(
                AbilityKind::Spell,
                Effect::Draw {
                    count: QuantityExpr::Fixed { value: 2 },
                    target: TargetFilter::Controller,
                },
            )]);
            state.objects.insert(card_id, card);
            let objects = state.objects.len();

            let ability = copy_ability(targets);
            let mut chain = state.clone();

            let mut events = Vec::new();
            resolve(&mut state, &ability, &mut events).expect("nothing is missing");

            let stack: Vec<_> = state.stack.iter().map(|entry| entry.id).collect();
            assert_eq!(stack, [ObjectId(20)], "card in {zone:?}");
            assert_eq!(exiled_card_copies(&events).count(), made);
            assert_eq!(state.objects.len(), objects + made);

            // Without a copy, the card isn't offered instead, and the next instruction is followed.
            if made == 0 && !has_left {
                let (waiting, life) = (chain.waiting_for.clone(), chain.players[0].life);
                let mut events = Vec::new();
                crate::game::effects::resolve_ability_chain(&mut chain, &ability, &mut events, 0)
                    .expect("resolves");
                assert_eq!(chain.waiting_for, waiting, "card in {zone:?}");
                assert_eq!(chain.players[0].life, life + 1);
                assert!(chain.objects[&card_id].casting_permissions.is_empty());
                let tried = |event: &GameEvent| {
                    matches!(
                        event,
                        GameEvent::EffectResolved {
                            kind: EffectKind::CastFromZone,
                            ..
                        }
                    )
                };
                assert!(!events.iter().any(tried), "{events:?}");
            }
        }
    }
}
