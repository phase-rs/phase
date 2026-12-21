use crate::game::ability_utils::build_resolved_from_def;
use crate::game::effects::prepare::open_copy_target_selection;
use crate::game::filter::{matches_target_filter, FilterContext};
use crate::types::ability::{
    AbilityKind, Effect, EffectError, EffectKind, ResolvedAbility, TargetFilter, TargetRef,
};
use crate::types::events::GameEvent;
use crate::types::game_state::{CastingVariant, GameState, StackEntry, StackEntryKind, WaitingFor};
use crate::types::identifiers::{ObjectId, TrackedSetId};
use crate::types::zones::Zone;

pub(crate) fn cast_copy_spell_cast_ledger_error(
    error: crate::types::resolved_commands::ResolvedLedgerEditReplayInvariantError,
) -> String {
    format!("failed to record cast copy: {error}")
}

/// CR 707.12: Cast a copy of a card/object. The copy is created from the
/// source object's copiable values and put onto the stack as part of casting.
pub fn resolve(
    state: &mut GameState,
    ability: &ResolvedAbility,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    let (target_filter, cost, count, constraint) = match &ability.effect {
        Effect::CastCopyOfCard {
            target,
            cost,
            count,
            constraint,
        } => (target, cost, count, constraint),
        _ => return Err(EffectError::MissingParam("CastCopyOfCard".to_string())),
    };

    let mut source_ids: Vec<ObjectId> = ability
        .targets
        .iter()
        .filter_map(|target| match target {
            TargetRef::Object(id) => Some(*id),
            TargetRef::Player(_) => None,
        })
        .collect();
    // The ability's own object occurrences, aligned with `source_ids` while
    // the sources are its targets (empty for a tracked-set population).
    let mut source_positions: Vec<usize> = ability
        .targets
        .iter()
        .enumerate()
        .filter(|(_, target)| matches!(target, TargetRef::Object(_)))
        .map(|(position, _)| position)
        .collect();

    if source_ids.is_empty() && references_tracked_set(target_filter) {
        source_positions.clear();
        let ctx = FilterContext::from_ability(ability);
        // CR 608.2c: Resolve the tracked-set sentinel from the resolving effect's
        // last known context before collecting the affected objects.
        let effective_filter =
            crate::game::targeting::resolve_tracked_set_sentinel(state, target_filter.clone());
        // CR 730.3c: the members, then the components this reader finds (D2, D7, D4).
        let binding = tracked_set_binding_from_filter(&effective_filter)
            .or_else(|| crate::game::targeting::latest_tracked_set_id(state).map(|id| (id, None)));
        source_ids = binding
            .map(|(id, caused_by)| {
                crate::game::merge::tracked_set_found_objects(
                    state,
                    id,
                    Some(ability),
                    caused_by.as_ref(),
                )
            })
            .unwrap_or_default()
            .into_iter()
            .filter(|id| matches_target_filter(state, *id, &effective_filter, &ctx))
            .filter(|id| copy_castable_from_original_zone(state, *id, ability.controller))
            .collect();

        if !source_ids.is_empty() {
            // CR 707.12a: "you may cast UP TO N of the copies" caps how many of
            // the copies may be cast. `count: None` (the 13 existing cards) means
            // every copy may be cast. The choice is always `up_to` (the player
            // chooses individually whether to cast each copy), so the cap is the
            // upper bound `min(N, available)`.
            let cap = count
                .as_ref()
                .map(|expr| {
                    crate::game::quantity::resolve_quantity_with_targets(state, expr, ability)
                        .max(0) as usize
                })
                .unwrap_or(source_ids.len());
            let choose = cap.min(source_ids.len());
            let mut resume = ability.clone();
            resume.effect = Effect::CastCopyOfCard {
                target: TargetFilter::None,
                cost: cost.clone(),
                // The cap and whole-set constraint are consumed by this choice;
                // the resumed cast of the chosen copies (explicit targets) must
                // not re-apply them.
                count: None,
                constraint: None,
            };
            resume.sub_ability = None;
            // CR 707.12a: under a "copy that card N times" loop the
            // `repeat_for` driver owns the iterations; this resume is the rest
            // of the CURRENT iteration and must not re-enter the loop.
            resume.repeat_for = None;
            super::append_to_pending_continuation(state, Some(Box::new(resume)));
            state.set_waiting_for(WaitingFor::ChooseFromZoneChoice {
                prior_choices: Default::default(),
                player: ability.controller,
                cards: source_ids,
                count: choose,
                up_to: true,
                constraint: constraint.clone(),
                source_id: ability.source_id,
                reciprocal_role: None,
            });
            return Ok(());
        }
    }

    if source_ids.is_empty() {
        events.push(GameEvent::EffectResolved {
            kind: EffectKind::CastCopyOfCard,
            source_id: ability.source_id,
            subject: None,
        });
        return Ok(());
    }

    for (index, source_id) in source_ids.iter().copied().enumerate() {
        if !copy_castable_from_original_zone(state, source_id, ability.controller) {
            continue;
        }
        let copy_id =
            cast_one_copy(state, source_id, ability, events).map_err(EffectError::InvalidParam)?;

        if !open_copy_target_selection(state, copy_id, ability.controller, None)
            .map_err(EffectError::InvalidParam)?
        {
            crate::game::casting_costs::commit_copy_cast(
                state,
                copy_id,
                ability.controller,
                events,
            )
            .map_err(|error| EffectError::InvalidParam(error.to_string()))?;
        } else {
            let mut resume = ability.clone();
            resume.effect = Effect::CastCopyOfCard {
                target: TargetFilter::None,
                cost: cost.clone(),
                count: None,
                constraint: None,
            };
            resume.sub_ability = None;
            // The rest of this iteration only (see the choice resume above).
            resume.repeat_for = None;
            if index + 1 < source_ids.len() {
                if source_positions.len() == source_ids.len() {
                    // The remaining sources are this ability's own target
                    // occurrences: project them, pins included.
                    resume.project_target_occurrences(&source_positions[index + 1..]);
                } else {
                    // A tracked-set population: fresh, unpinned.
                    resume.set_unpinned_targets(
                        source_ids[index + 1..]
                            .iter()
                            .copied()
                            .map(TargetRef::Object)
                            .collect(),
                    );
                }
            } else {
                resume.clear_targets();
            }
            super::append_to_pending_continuation(state, Some(Box::new(resume)));
            return Ok(());
        }
    }

    events.push(GameEvent::EffectResolved {
        kind: EffectKind::CastCopyOfCard,
        source_id: ability.source_id,
        subject: None,
    });
    Ok(())
}

/// CR 707.12 + CR 601.3 + CR 113.6f + CR 601.2e + CR 608.2d: the copy is
/// created in the original's zone and cast from there, copying the original's
/// cast-origin restrictions (Haakon, Stromgald Scourge), and requiring legal
/// targets if the copy is an Aura (CR 303.4a) or a targeted spell. A copy that
/// can't legally be cast is neither offered nor created. A missing source is
/// left to `cast_one_copy`, which reports it.
fn copy_castable_from_original_zone(
    state: &GameState,
    source_id: ObjectId,
    caster: crate::types::player::PlayerId,
) -> bool {
    let Some(source) = state.objects.get(&source_id) else {
        return true;
    };
    let origin = crate::game::game_object::CastOrigin::of(source);
    if !crate::game::restrictions::restrictions_permit_cast_origin(
        &source.casting_restrictions,
        caster,
        Some(origin),
    ) {
        return false;
    }
    // CR 303.4a + CR 601.2e + CR 608.2d: An Aura copy must have at least one
    // legal Enchant target on the battlefield/zone to be castable.
    if let Some(filter) = crate::game::zone_pipeline::aura_enchant_filter_of(source) {
        return !crate::game::targeting::find_legal_targets(state, &filter, caster, source_id)
            .is_empty();
    }
    // CR 601.2e + CR 608.2d: A spell copy with required targets is castable
    // only when a legal target assignment exists at announcement.
    if let Some(def) = crate::game::casting::combined_spell_ability_def(source) {
        let mut temp = build_resolved_from_def(&def, source_id, caster);
        temp.context.cast_from_zone = Some(origin.zone);
        // CR 601.2b + CR 107.3b: Publish any text-defined announce-locked X
        // before applying the `{X}`-in-mana-cost X = 0 fallback.
        crate::game::ability_utils::publish_announced_x(state, &mut temp, caster, source_id);
        if source.mana_cost.has_x() && temp.chosen_x.is_none() {
            temp.set_chosen_x_recursive(0);
        }
        return crate::game::ability_utils::announcing_target_assignment_exists(
            state,
            &temp,
            def.distribute.as_ref(),
            &temp.target_constraints,
        )
        .unwrap_or(false);
    }
    true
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

/// CR 608.2c: the tracked set a (possibly composed) filter reads, with that
/// node's `caused_by` (D4).
fn tracked_set_binding_from_filter(
    filter: &TargetFilter,
) -> Option<(TrackedSetId, Option<crate::types::ability::ThisWayCause>)> {
    match filter {
        TargetFilter::TrackedSet { id } => Some((*id, None)),
        TargetFilter::TrackedSetFiltered { id, caused_by, .. } => Some((*id, *caused_by)),
        TargetFilter::Or { filters } | TargetFilter::And { filters } => {
            filters.iter().find_map(tracked_set_binding_from_filter)
        }
        TargetFilter::Not { filter } => tracked_set_binding_from_filter(filter),
        _ => None,
    }
}

fn cast_one_copy(
    state: &mut GameState,
    source_id: ObjectId,
    ability: &ResolvedAbility,
    events: &mut Vec<GameEvent>,
) -> Result<ObjectId, String> {
    let (mut source, card_id, origin) = {
        let Some(source) = state.objects.get(&source_id) else {
            return Err(format!("copy source {source_id:?} not found"));
        };
        (
            source.clone(),
            source.card_id,
            crate::game::game_object::CastOrigin::of(source),
        )
    };
    let origin_zone = origin.zone;
    // CR 123.1 + CR 707.2 + CR 707.12: the copy has the card's copiable values;
    // stickers and their changes aren't among them. Stripped before anything
    // (the spell ability, the keyword snapshot) is derived from the clone.
    crate::game::stickers::remove_stickers_from_copy(&mut source);
    crate::game::ledger::validate_spell_cast_recording(state, ability.controller)
        .map_err(cast_copy_spell_cast_ledger_error)?;

    let copy_id = ObjectId(state.next_object_id);
    state.next_object_id += 1;

    // Capture `{X}` and Aura status and build the spell ability BEFORE moving `source`.
    let has_x = source.mana_cost.has_x();
    let is_aura = crate::game::zone_pipeline::aura_enchant_filter_of(&source).is_some();
    // CR 707.12 + CR 608.2c + CR 608.3a: Combine only `AbilityKind::Spell`
    // abilities. Permanents carry no spell ability (their activated/triggered
    // abilities never execute on the stack when cast as permanent spell copies).
    let ability_def = crate::game::casting::combined_spell_ability_def(&source);
    let mut copy = source;
    copy.id = copy_id;
    copy.controller = ability.controller;
    copy.owner = ability.controller;
    // CR 707.12 + CR 601.2a: The copy is created and cast as a spell on the stack.
    // allow-raw-zone: spell-copy birth directly on stack has no from-zone event (CR 707.12).
    copy.zone = Zone::Stack;
    copy.is_token = false;
    // The clone above may carry a token source's descriptor; a nontoken
    // spell copy has no intrinsic token body.
    copy.token_art = None;
    // CR 707.12a: the copy is NOT represented by a card, so abilities gated on
    // "if this spell is represented by a card" (e.g. Cipher's encode, CR 702.99a)
    // must not fire for it. `is_token` stays false (this copy goes to the
    // graveyard like a card per the engine's CastCopyOfCard model), so the
    // copy-ness is recorded separately here.
    copy.is_copy = true;
    copy.tapped = false;
    copy.prepared = None;
    copy.prepared_copy_source = None;
    // CR 707.12: The copy is created in the same zone as the source object before casting.
    copy.cast_from_zone = Some(origin_zone);
    copy.copied_from_zone = Some(origin);
    copy.cost_x_paid = None;
    copy.kickers_paid.clear();
    copy.additional_cost_payment_count = 0;
    // CR 707.12: the copy is cast, but it pays its OWN costs — the source's
    // payment record must not carry over. This path bypasses `finalize_cast`
    // (see the keyword-snapshot block below), so the helper establishes the
    // fresh-cast no-payment baseline; a future variant that actually pays
    // mana for the copy must stamp AFTER this reset.
    copy.clear_cast_payment_stamps();
    crate::game::zones::resolve_and_apply_copy_creation(state, copy);

    // CR 611.2f + CR 707.12: This cast path bypasses `finalize_cast`, so snapshot
    // the copy's effective keywords here (mirroring the finalize_cast snapshot at
    // casting_costs.rs). The post-record SpellCast trigger seams (Cascade per
    // CR 702.85a, Demonstrate per CR 702.144a) read `obj.cast_spell_keywords`
    // rather than re-querying `effective_spell_keywords`; without this, a copy of
    // a printed-Cascade card would carry an empty snapshot and silently drop its
    // Cascade trigger. `effective_spell_keyword_instances` preserves multi-instance
    // keywords (Cascade x2, Ripple) exactly as the seams' instance counting expects.
    crate::game::casting::snapshot_cast_spell_keywords(state, ability.controller, copy_id);

    let mut resolved = if let Some(def) = ability_def {
        Some(build_resolved_from_def(&def, copy_id, ability.controller))
    } else if is_aura {
        // CR 303.4a + CR 608.3c: An Aura spell has no separate spell effect, so
        // carry the empty placeholder (matching `casting.rs`) so copy
        // announcement collects its Enchant target slot and resolution attaches.
        Some(
            ResolvedAbility::new(
                Effect::Unimplemented {
                    name: String::new(),
                    description: None,
                },
                Vec::new(),
                copy_id,
                ability.controller,
            )
            .kind(AbilityKind::Spell),
        )
    } else {
        None
    };
    if let Some(resolved) = resolved.as_mut() {
        resolved.context.cast_from_zone = Some(origin_zone);
        // CR 707.12: a cast copy declares only the targets chosen for it.
        resolved.start_target_record_recursive();
        // CR 601.2b: Publish any text-defined announce-locked X before falling
        // back to X = 0 for `{X}` in mana cost.
        crate::game::ability_utils::publish_announced_x(
            state,
            resolved,
            ability.controller,
            copy_id,
        );
    }
    if has_x && resolved.as_ref().is_none_or(|r| r.chosen_x.is_none()) {
        // CR 107.3b + CR 202.3e: Casting a spell with `{X}` in its mana cost
        // without paying its mana cost requires choosing 0 as the value for X.
        state
            .objects
            .get_mut(&copy_id)
            .expect("copy exists")
            .cost_x_paid = Some(0);
        if let Some(r) = resolved.as_mut() {
            r.set_chosen_x_recursive(0);
        }
    }

    // CR 707.12 + CR 707.10: the copy-onto-stack authority emits `StackPushed`.
    crate::game::stack::push_copy_to_stack(
        state,
        StackEntry {
            id: copy_id,
            source_id: copy_id,
            controller: ability.controller,
            kind: StackEntryKind::Spell {
                card_id,
                ability: resolved.map(Box::new),
                casting_variant: CastingVariant::Normal,
                // CR 118.9 + CR 601.2f: "Without paying its mana cost" is an alternative cost.
                // DEFERRED: the parsed `Effect::CastCopyOfCard.cost` is intentionally
                // ignored here. Every card in this class today is a free recast, so
                // the parser only ever emits `ManaCost::zero()`; the copy is cast for
                // free (`actual_mana_spent: 0`). A future "cast a copy and pay {cost}"
                // card must thread that alt-cost into this stack entry at this site.
                actual_mana_spent: 0,
            },
        },
        None,
        events,
    );
    // CR 707.12 + CR 601.2i: the copy becomes cast once its announcement is
    // complete (`casting_costs::commit_copy_cast`): immediately when it has
    // no target to announce, else at the end of its announcement walk.
    Ok(copy_id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    use crate::game::zones::create_object;
    use crate::types::ability::{AbilityDefinition, AbilityKind};
    use crate::types::card_type::CoreType;
    use crate::types::identifiers::{CardId, TrackedSetId};
    use crate::types::mana::ManaCost;
    use crate::types::player::PlayerId;

    fn add_exiled_spell_card(state: &mut GameState, name: &str) -> ObjectId {
        let owner = PlayerId(0);
        let id = create_object(
            state,
            CardId(state.next_object_id),
            owner,
            name.to_string(),
            Zone::Exile,
        );
        let obj = state.objects.get_mut(&id).expect("created object exists");
        obj.card_types.core_types.push(CoreType::Instant);
        obj.abilities = Arc::new(vec![AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::Unimplemented {
                name: "test spell".to_string(),
                description: None,
            },
        )]);
        id
    }

    #[test]
    fn cast_copy_of_card_stamps_a_fresh_cast_occurrence() {
        let mut state = GameState::new_two_player(7);
        let source_id = add_exiled_spell_card(&mut state, "Fresh Copy");
        let inherited = crate::types::game_state::CastOccurrence {
            caster: PlayerId(1),
            turn_journal_index: 19,
        };
        state.objects.get_mut(&source_id).unwrap().cast_occurrence = Some(inherited);
        let ability = ResolvedAbility::new(
            Effect::CastCopyOfCard {
                target: TargetFilter::None,
                cost: ManaCost::zero(),
                count: None,
                constraint: None,
            },
            vec![TargetRef::Object(source_id)],
            ObjectId(99),
            PlayerId(0),
        );
        let mut events = Vec::new();

        let copy_id = cast_one_copy(&mut state, source_id, &ability, &mut events)
            .expect("the card copy is put on the stack");
        // CR 601.2i: the copy becomes cast when its announcement completes.
        crate::game::casting_costs::commit_copy_cast(&mut state, copy_id, PlayerId(0), &mut events)
            .expect("the card copy is cast");
        let expected = crate::types::game_state::CastOccurrence {
            caster: PlayerId(0),
            turn_journal_index: 0,
        };

        assert_eq!(state.objects[&source_id].cast_occurrence, Some(inherited));
        assert_eq!(state.objects[&copy_id].cast_occurrence, Some(expected));
        assert_eq!(
            state
                .stack
                .back()
                .and_then(StackEntry::ability)
                .and_then(|ability| ability.cast_occurrence),
            Some(expected)
        );
        assert_eq!(state.spells_cast_this_turn_by_player[&PlayerId(0)].len(), 1);
        assert_eq!(
            state.spells_cast_this_turn_by_player[&PlayerId(0)][0].spell_object_id,
            Some(copy_id)
        );
        assert!(events.iter().any(|event| matches!(
            event,
            GameEvent::SpellCast { object_id, .. } if *object_id == copy_id
        )));
    }

    #[test]
    fn spell_cast_writer_error_mappings_are_explicit_and_non_panicking_for_card_copy() {
        use crate::types::resolved_commands::{ResolvedLedgerEdit, ResolvedRulesCommand};

        let mut state = GameState::new_two_player(7);
        state.waiting_for = WaitingFor::ResolveAllReady { epoch: 41 };
        let source_id = add_exiled_spell_card(&mut state, "Overflow Copy");
        let copy_id = ObjectId(state.next_object_id);
        state.spells_cast_this_game.insert(PlayerId(0), u32::MAX);
        let ability = ResolvedAbility::new(
            Effect::CastCopyOfCard {
                target: TargetFilter::None,
                cost: ManaCost::zero(),
                count: None,
                constraint: None,
            },
            vec![TargetRef::Object(source_id)],
            ObjectId(99),
            PlayerId(0),
        );
        let source_before = serde_json::to_value(&state.objects[&source_id]).unwrap();
        let stack_before = state.stack.clone();
        let next_object_id_before = state.next_object_id;
        let journal_len_before = state.resolved_rules_journal.entries().len();
        let mut events = Vec::new();

        let error = resolve(&mut state, &ability, &mut events)
            .expect_err("the real cast-copy writer must propagate ledger overflow");
        assert!(matches!(
            error,
            EffectError::InvalidParam(ref message)
                if message == "failed to record cast copy: resolved ledger command overflows a counter"
        ));
        assert_eq!(
            serde_json::to_value(&state.objects[&source_id]).unwrap(),
            source_before
        );
        assert!(!state.objects.contains_key(&copy_id));
        assert_eq!(state.stack, stack_before);
        assert_eq!(state.next_object_id, next_object_id_before);
        assert!(events.is_empty());
        assert!(state.spells_cast_this_turn_by_player.is_empty());
        assert_eq!(
            state.resolved_rules_journal.entries().len(),
            journal_len_before
        );
        assert!(!state.resolved_rules_journal.entries().iter().any(|entry| {
            matches!(
                entry.command.as_ref(),
                Some(ResolvedRulesCommand::LedgerEdit(command))
                    if matches!(command.edit, ResolvedLedgerEdit::SpellCast { .. })
            )
        }));
        assert!(matches!(
            state.waiting_for,
            WaitingFor::ResolveAllReady { epoch: 41 }
        ));
    }

    #[test]
    fn explicit_target_casts_a_stack_copy_without_moving_source_card() {
        let mut state = GameState::new_two_player(7);
        let source_id = add_exiled_spell_card(&mut state, "Lightning Bolt");
        let source_card_id = state
            .objects
            .get(&source_id)
            .expect("source exists")
            .card_id;
        let mut events = Vec::new();
        let ability = ResolvedAbility::new(
            Effect::CastCopyOfCard {
                target: TargetFilter::None,
                cost: ManaCost::zero(),
                count: None,
                constraint: None,
            },
            vec![TargetRef::Object(source_id)],
            ObjectId(99),
            PlayerId(0),
        );

        resolve(&mut state, &ability, &mut events).expect("cast copy resolves");

        assert_eq!(
            state.objects.get(&source_id).expect("source exists").zone,
            Zone::Exile
        );
        assert_eq!(state.stack.len(), 1);
        let copy_id = state.stack.back().expect("copy on stack").id;
        let copy = state.objects.get(&copy_id).expect("copy object exists");
        assert_eq!(copy.zone, Zone::Stack);
        assert!(!copy.is_token);
        assert_eq!(copy.owner, PlayerId(0));
        assert_eq!(copy.controller, PlayerId(0));
        assert!(matches!(
            state.stack.back().expect("copy on stack").kind,
            StackEntryKind::Spell { card_id, .. } if card_id == source_card_id
        ));
        assert!(events.iter().any(|event| {
            matches!(event, GameEvent::SpellCast { object_id, .. } if *object_id == copy_id)
        }));
    }

    /// CR 707.12 (issue #5943): the copy is cast, but pays its OWN (zero)
    /// costs — the source object's cast-payment record must not carry over.
    /// This path bypasses `finalize_cast`, so `clear_cast_payment_stamps` in
    /// `cast_one_copy` is the fresh-cast no-payment baseline. The source keeps
    /// its own record (reach-guard).
    #[test]
    fn cast_copy_resets_cast_payment_stamps() {
        let mut state = GameState::new_two_player(7);
        let source_id = add_exiled_spell_card(&mut state, "Lightning Bolt");
        // Stamp all five cast-payment fields non-default, including a
        // synthetic Phyrexian life payment, to verify the copy reset.
        {
            let lki = state.objects[&source_id].snapshot_for_mana_spent();
            let obj = state.objects.get_mut(&source_id).unwrap();
            obj.mana_spent_to_cast = true;
            obj.colors_spent_to_cast
                .add(crate::types::mana::ManaColor::White, 2);
            obj.mana_spent_to_cast_amount = 2;
            obj.phyrexian_life_paid = 1;
            obj.mana_spent_source_snapshots
                .push(crate::types::game_state::ManaSpentSourceSnapshot { source_id, lki });
        }
        let mut events = Vec::new();
        let ability = ResolvedAbility::new(
            Effect::CastCopyOfCard {
                target: TargetFilter::None,
                cost: ManaCost::zero(),
                count: None,
                constraint: None,
            },
            vec![TargetRef::Object(source_id)],
            ObjectId(99),
            PlayerId(0),
        );

        resolve(&mut state, &ability, &mut events).expect("cast copy resolves");

        let copy_id = state.stack.back().expect("copy on stack").id;
        assert_ne!(copy_id, source_id, "the copy is a distinct object");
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
        // Reach-guard: the SOURCE keeps its payment record.
        assert_eq!(
            state.objects[&source_id].mana_spent_to_cast_amount, 2,
            "source keeps its own payment record"
        );
        assert_eq!(
            state.objects[&source_id].phyrexian_life_paid, 1,
            "source keeps its own Phyrexian life-payment record"
        );
    }

    #[test]
    fn tracked_set_opens_up_to_choice_for_copies_to_cast() {
        let mut state = GameState::new_two_player(7);
        let first = add_exiled_spell_card(&mut state, "Opt");
        let second = add_exiled_spell_card(&mut state, "Consider");
        state
            .tracked_object_sets
            .insert(TrackedSetId(1), vec![first, second]);
        let mut events = Vec::new();
        let ability = ResolvedAbility::new(
            Effect::CastCopyOfCard {
                target: TargetFilter::TrackedSet {
                    id: TrackedSetId(0),
                },
                cost: ManaCost::zero(),
                count: None,
                constraint: None,
            },
            Vec::new(),
            ObjectId(99),
            PlayerId(0),
        );

        resolve(&mut state, &ability, &mut events).expect("choice opens");

        match &state.waiting_for {
            WaitingFor::ChooseFromZoneChoice {
                player,
                cards,
                count,
                up_to,
                ..
            } => {
                assert_eq!(*player, PlayerId(0));
                assert_eq!(*count, 2);
                assert!(*up_to);
                assert_eq!(cards, &vec![first, second]);
            }
            other => panic!("expected ChooseFromZoneChoice, got {other:?}"),
        }
        assert!(state.active_ability_continuation().is_some());
        assert!(events.is_empty());
    }

    #[test]
    fn tracked_set_choice_uses_resolved_filter_id_not_latest_set() {
        let mut state = GameState::new_two_player(7);
        let first = add_exiled_spell_card(&mut state, "Opt");
        let latest = add_exiled_spell_card(&mut state, "Consider");
        state
            .tracked_object_sets
            .insert(TrackedSetId(1), vec![first]);
        state
            .tracked_object_sets
            .insert(TrackedSetId(2), vec![latest]);
        let mut events = Vec::new();
        let ability = ResolvedAbility::new(
            Effect::CastCopyOfCard {
                target: TargetFilter::TrackedSet {
                    id: TrackedSetId(1),
                },
                cost: ManaCost::zero(),
                count: None,
                constraint: None,
            },
            Vec::new(),
            ObjectId(99),
            PlayerId(0),
        );

        resolve(&mut state, &ability, &mut events).expect("choice opens");

        match &state.waiting_for {
            WaitingFor::ChooseFromZoneChoice { cards, .. } => {
                assert_eq!(cards, &vec![first]);
            }
            other => panic!("expected ChooseFromZoneChoice, got {other:?}"),
        }
        assert!(events.is_empty());
    }

    #[test]
    fn cast_copy_uses_spell_ability_when_non_spell_ability_is_first() {
        let mut state = GameState::new_two_player(7);
        let source_id = add_exiled_spell_card(&mut state, "Lightning Bolt");
        let source = state
            .objects
            .get_mut(&source_id)
            .expect("source object exists");
        source.abilities = Arc::new(vec![
            AbilityDefinition::new(
                AbilityKind::Activated,
                Effect::Unimplemented {
                    name: "activated ability".to_string(),
                    description: None,
                },
            ),
            AbilityDefinition::new(
                AbilityKind::Spell,
                Effect::Unimplemented {
                    name: "spell ability".to_string(),
                    description: None,
                },
            ),
        ]);
        let mut events = Vec::new();
        let ability = ResolvedAbility::new(
            Effect::CastCopyOfCard {
                target: TargetFilter::None,
                cost: ManaCost::zero(),
                count: None,
                constraint: None,
            },
            vec![TargetRef::Object(source_id)],
            ObjectId(99),
            PlayerId(0),
        );

        resolve(&mut state, &ability, &mut events).expect("cast copy resolves");

        let entry = state.stack.back().expect("copy on stack");
        match &entry.kind {
            StackEntryKind::Spell {
                ability: Some(resolved),
                ..
            } => assert!(matches!(
                resolved.effect,
                Effect::Unimplemented { ref name, .. } if name == "spell ability"
            )),
            other => panic!("expected spell with resolved ability, got {other:?}"),
        }
    }

    #[test]
    fn cast_copy_snapshots_printed_keywords_for_spellcast_seams() {
        use crate::types::keywords::Keyword;

        // CR 611.2f + CR 707.12: A copy cast via this effect bypasses
        // `finalize_cast`, so the cast-time keyword snapshot must be stamped here.
        // The post-record SpellCast trigger seams (Cascade per CR 702.85a,
        // Demonstrate per CR 702.144a) read `obj.cast_spell_keywords`; if the copy
        // were left with an empty snapshot, a copy of a printed-Cascade card would
        // silently drop its Cascade trigger.
        let mut state = GameState::new_two_player(7);
        let source_id = add_exiled_spell_card(&mut state, "Bloodbraid Elf");
        {
            let source = state
                .objects
                .get_mut(&source_id)
                .expect("source object exists");
            source.keywords.push(Keyword::Cascade);
        }
        let mut events = Vec::new();
        let ability = ResolvedAbility::new(
            Effect::CastCopyOfCard {
                target: TargetFilter::None,
                cost: ManaCost::zero(),
                count: None,
                constraint: None,
            },
            vec![TargetRef::Object(source_id)],
            ObjectId(99),
            PlayerId(0),
        );

        resolve(&mut state, &ability, &mut events).expect("cast copy resolves");

        let copy_id = state.stack.back().expect("copy on stack").id;
        let copy = state.objects.get(&copy_id).expect("copy object exists");
        assert!(
            copy.cast_spell_keywords
                .iter()
                .any(|k| matches!(k, Keyword::Cascade)),
            "cast-copy of a printed-Cascade card must snapshot Cascade so the \
             post-record SpellCast seam can enqueue the trigger"
        );

        // Drive the post-record SpellCast seam end-to-end: the snapshot stamped
        // above must let the Cascade trigger enqueue even though this cast path
        // bypassed `finalize_cast`.
        let cast_event = events
            .iter()
            .find_map(|event| match event {
                GameEvent::SpellCast { object_id, .. } if *object_id == copy_id => {
                    Some(event.clone())
                }
                _ => None,
            })
            .expect("cast-copy emits a SpellCast event for the copy");
        crate::game::triggers::process_triggers(&mut state, &[cast_event]);

        assert!(
            state.stack.iter().any(|entry| matches!(
                &entry.kind,
                StackEntryKind::TriggeredAbility { ability, .. }
                    if matches!(ability.effect, Effect::Cascade)
            )),
            "a cast copy of a printed-Cascade card should enqueue a Cascade trigger \
             via the SpellCast seam reading the cast-time keyword snapshot"
        );
    }

    /// CR 707.12 + CR 608.3a: A permanent card with an activated ability must
    /// NOT attach that activated ability as `StackEntryKind::Spell.ability` when
    /// cast as a copy.
    #[test]
    fn cast_copy_of_permanent_with_activated_ability_has_no_spell_ability() {
        use crate::types::ability::{AbilityDefinition, ManaProduction};
        use crate::types::mana::ManaColor;

        let mut state = GameState::new_two_player(7);
        let source_cid = CardId(state.next_object_id);
        let source_id = create_object(
            &mut state,
            source_cid,
            PlayerId(0),
            "Llanowar Elves".to_string(),
            Zone::Exile,
        );
        {
            let obj = state.objects.get_mut(&source_id).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.abilities = Arc::new(vec![AbilityDefinition::new(
                AbilityKind::Activated,
                Effect::Mana {
                    produced: ManaProduction::Fixed {
                        colors: vec![ManaColor::Green],
                        contribution: crate::types::ability::ManaContribution::Base,
                    },
                    restrictions: Vec::new(),
                    grants: Vec::new(),
                    expiry: None,
                    target: None,
                },
            )]);
        }
        let ability = ResolvedAbility::new(
            Effect::CastCopyOfCard {
                target: TargetFilter::None,
                cost: ManaCost::zero(),
                count: None,
                constraint: None,
            },
            vec![TargetRef::Object(source_id)],
            ObjectId(99),
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).expect("permanent copy casts cleanly");

        let entry = state.stack.back().expect("copy on stack");
        assert!(
            matches!(entry.kind, StackEntryKind::Spell { ability: None, .. }),
            "permanent copy must carry ability: None on the stack, got {:?}",
            entry.kind
        );
    }

    /// CR 303.4a + CR 601.2e: An Aura copy carries the empty Spell placeholder
    /// so copy announcement collects its Enchant slot, and
    /// `copy_castable_from_original_zone` rejects it when no legal host exists.
    #[test]
    fn cast_copy_of_aura_builds_placeholder_and_filters_untargetable_copy() {
        use crate::types::ability::TypedFilter;
        use crate::types::keywords::Keyword;

        let mut state = GameState::new_two_player(7);
        let aura_cid = CardId(state.next_object_id);
        let aura_id = create_object(
            &mut state,
            aura_cid,
            PlayerId(0),
            "Pacifism".to_string(),
            Zone::Exile,
        );
        {
            let obj = state.objects.get_mut(&aura_id).unwrap();
            obj.card_types.core_types.push(CoreType::Enchantment);
            obj.card_types.subtypes.push("Aura".to_string());
            obj.keywords.push(Keyword::Enchant(TargetFilter::Typed(
                TypedFilter::creature(),
            )));
        }

        // No creature on the battlefield -> Aura copy is not castable.
        assert!(
            !copy_castable_from_original_zone(&state, aura_id, PlayerId(0)),
            "Aura copy with no legal Enchant target must not be castable"
        );

        // Add a creature -> Aura copy becomes castable and carries the empty Spell placeholder.
        let creature_cid = CardId(state.next_object_id);
        let creature = create_object(
            &mut state,
            creature_cid,
            PlayerId(0),
            "Grizzly Bears".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&creature)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);
        assert!(copy_castable_from_original_zone(
            &state,
            aura_id,
            PlayerId(0)
        ));

        let ability = ResolvedAbility::new(
            Effect::CastCopyOfCard {
                target: TargetFilter::None,
                cost: ManaCost::zero(),
                count: None,
                constraint: None,
            },
            vec![TargetRef::Object(aura_id)],
            ObjectId(99),
            PlayerId(0),
        );
        let mut events = Vec::new();
        let copy_id =
            cast_one_copy(&mut state, aura_id, &ability, &mut events).expect("Aura copy pushed");
        let entry = state.stack.back().expect("copy on stack");
        assert_eq!(entry.id, copy_id);
        match &entry.kind {
            StackEntryKind::Spell {
                ability: Some(placeholder),
                ..
            } => {
                assert_eq!(placeholder.kind, AbilityKind::Spell);
                assert!(matches!(
                    &placeholder.effect,
                    Effect::Unimplemented {
                        name,
                        description: None,
                    } if name.is_empty()
                ));
            }
            other => panic!("expected Aura placeholder spell ability, got {other:?}"),
        }
    }

    /// CR 107.3b + CR 202.3e + R1-B4: Casting an `{X}` spell copy without paying
    /// its mana cost stamps `cost_x_paid = Some(0)` and `chosen_x = Some(0)`;
    /// `copy_castable_from_original_zone` threads `cast_from_zone` and runs
    /// `publish_announced_x` before the `{X}` X=0 fallback.
    #[test]
    fn cast_copy_of_x_spell_stamps_zero_and_threads_constraint() {
        use crate::types::ability::{
            AbilityDefinition, ChooseFromZoneConstraint, Comparator, MultiTargetSpec, QuantityExpr,
            QuantityRef,
        };
        use crate::types::mana::ManaCostShard;

        let mut state = GameState::new_two_player(7);
        let blaze_cid = CardId(state.next_object_id);
        let blaze_id = create_object(
            &mut state,
            blaze_cid,
            PlayerId(0),
            "Blaze".to_string(),
            Zone::Exile,
        );
        {
            let obj = state.objects.get_mut(&blaze_id).unwrap();
            obj.card_types.core_types.push(CoreType::Sorcery);
            obj.mana_cost = ManaCost::Cost {
                shards: vec![ManaCostShard::X, ManaCostShard::Red],
                generic: 0,
            };
            obj.abilities = Arc::new(vec![AbilityDefinition::new(
                AbilityKind::Spell,
                Effect::DealDamage {
                    amount: QuantityExpr::Ref {
                        qty: QuantityRef::Variable {
                            name: "X".to_string(),
                        },
                    },
                    target: TargetFilter::Any,
                    damage_source: None,
                    excess: None,
                },
            )]);
        }
        assert!(copy_castable_from_original_zone(
            &state,
            blaze_id,
            PlayerId(0)
        ));

        let ability = ResolvedAbility::new(
            Effect::CastCopyOfCard {
                target: TargetFilter::None,
                cost: ManaCost::zero(),
                count: None,
                constraint: None,
            },
            vec![TargetRef::Object(blaze_id)],
            ObjectId(99),
            PlayerId(0),
        );
        let mut events = Vec::new();
        let copy_id =
            cast_one_copy(&mut state, blaze_id, &ability, &mut events).expect("Blaze copy pushed");
        assert_eq!(state.objects[&copy_id].cost_x_paid, Some(0));
        let entry = state.stack.back().expect("copy on stack");
        let resolved = entry.ability().expect("spell ability");
        assert_eq!(resolved.chosen_x, Some(0));

        // R1-B4: A spell with text-defined announced_x ("where X is the number
        // of creatures you control") and multi_target min=X must publish X
        // before target-assignment existence runs.
        let text_x_cid = CardId(state.next_object_id);
        let text_x_id = create_object(
            &mut state,
            text_x_cid,
            PlayerId(0),
            "TextX Spell".to_string(),
            Zone::Exile,
        );
        {
            let mut def = AbilityDefinition::new(
                AbilityKind::Spell,
                Effect::Destroy {
                    target: TargetFilter::Typed(crate::types::ability::TypedFilter::creature()),
                    cant_regenerate: false,
                },
            );
            def.announced_x = Some(QuantityExpr::Fixed { value: 1 });
            def.multi_target = Some(MultiTargetSpec {
                min: QuantityExpr::Ref {
                    qty: QuantityRef::Variable {
                        name: "X".to_string(),
                    },
                },
                max: Some(QuantityExpr::Ref {
                    qty: QuantityRef::Variable {
                        name: "X".to_string(),
                    },
                }),
            });
            let obj = state.objects.get_mut(&text_x_id).unwrap();
            obj.card_types.core_types.push(CoreType::Instant);
            obj.abilities = Arc::new(vec![def]);
        }
        // 0 creatures on battlefield, announced_x = 1 required -> not castable.
        assert!(!copy_castable_from_original_zone(
            &state,
            text_x_id,
            PlayerId(0)
        ));
        // Add 1 creature -> announced_x = 1 is published and targetable.
        let c_cid = CardId(state.next_object_id);
        let c = create_object(
            &mut state,
            c_cid,
            PlayerId(0),
            "Bear".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&c)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);
        assert!(copy_castable_from_original_zone(
            &state,
            text_x_id,
            PlayerId(0)
        ));

        // TotalManaValue constraint threads into WaitingFor::ChooseFromZoneChoice.
        state
            .tracked_object_sets
            .insert(TrackedSetId(5), vec![blaze_id]);
        let constrained = ResolvedAbility::new(
            Effect::CastCopyOfCard {
                target: TargetFilter::TrackedSet {
                    id: TrackedSetId(5),
                },
                cost: ManaCost::zero(),
                count: None,
                constraint: Some(ChooseFromZoneConstraint::TotalManaValue {
                    comparator: Comparator::LE,
                    value: 6,
                }),
            },
            Vec::new(),
            ObjectId(99),
            PlayerId(0),
        );
        let mut choice_events = Vec::new();
        resolve(&mut state, &constrained, &mut choice_events).expect("choice opens");
        assert!(matches!(
            &state.waiting_for,
            WaitingFor::ChooseFromZoneChoice {
                constraint: Some(ChooseFromZoneConstraint::TotalManaValue {
                    comparator: Comparator::LE,
                    value: 6,
                }),
                up_to: true,
                ..
            }
        ));
    }
}
