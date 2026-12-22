//! Alchemy spellbooks (digital-only, no CR entry). A spellbook is a fixed,
//! card-specific list of card names. [`Effect::DraftFromSpellbook`] takes one
//! card from it and creates that card in a destination zone, in one of three
//! wordings ([`SpellbookSelection`]):
//!
//! * "draft a card from X's spellbook" — the game offers three distinct entries
//!   chosen at random and the controller chooses one of them;
//! * "conjure a card of your choice from X's spellbook" — the controller
//!   chooses from the whole spellbook;
//! * "conjure a random card from X's spellbook" — one entry is picked at
//!   random, with no prompt.
//!
//! This composes two existing building blocks rather than reinventing them:
//!
//! * the interactive choice pauses on [`WaitingFor::SpellbookDraft`] (resumed by
//!   `GameAction::SubmitSpellbookDraft` in `engine.rs`); and
//! * card creation shares the printed-face lookup in [`super::conjure`].
//!   Battlefield destinations pass through outside-game entry replacement
//!   consultation before the chosen face enters the game.
//!
//! The instruction carries the list of the card it is printed on, so it does not matter
//! what its source is or becomes. An instruction from an older save has no list and uses
//! the source object's own.

use crate::types::ability_visit::{
    effects_mut, nodes, visit_ability_def, visit_copiable_values, visit_effect,
    visit_own_resolution_effects, visit_trigger, DefinitionNode,
};
use crate::types::card::{CardFace, PrintedCardRef};
use crate::types::game_state::{
    PendingCastOwner, PersistedRestoreError, RandomDraw, TriggerSourceContext,
};
use rand::seq::IndexedRandom; // rand 0.9: `choose_multiple` on `[T]` lives here.
use rand::Rng;
use std::borrow::Cow;
use std::collections::HashMap;
use std::ops::ControlFlow;
use std::sync::Arc;

use crate::database::CardDatabase;
use crate::game::game_object::GameObject;
use crate::types::ability::{
    AbilityDefinition, AbilityProvenance, CharacteristicSetRef, ChosenAttribute, ConjureCard,
    ConjureSource, ContinuousModification, CopiableValues, CopyEffectInstanceRef, Effect,
    EffectError, EffectKind, LatchedCopiableSnapshot, QuantityExpr, ReplacementDefinition,
    ResolvedAbility, SpellbookSelection, StaticDefinition, TriggerDefinition,
    TriggerDefinitionOccurrenceRef,
};
use crate::types::events::GameEvent;
use crate::types::game_state::{CopiedCardData, GameState, WaitingFor};
use crate::types::zones::Zone;

/// Digital-only Alchemy (no CR entry): a draft shows three cards chosen at
/// random from the spellbook. Each draft samples independently.
const SPELLBOOK_DRAFT_OFFER_SIZE: usize = 3;

pub(crate) fn draft_effect(effect: &Effect) -> ControlFlow<()> {
    if matches!(effect, Effect::DraftFromSpellbook { .. }) {
        ControlFlow::Break(())
    } else {
        ControlFlow::Continue(())
    }
}

/// Whether `ability` holds a spellbook instruction without its list, from an older save.
pub(crate) fn lacks_book(ability: &ResolvedAbility) -> bool {
    visit_own_resolution_effects(&ability.effect, &mut |effect| match effect {
        Effect::DraftFromSpellbook { book: None, .. } => ControlFlow::Break(()),
        _ => ControlFlow::Continue(()),
    })
    .is_break()
        || ability.mode_abilities.iter().any(lacks_list)
        || ability.child_links().any(|(_, child)| lacks_book(child))
}

fn clear_book(effect: &mut Effect) -> ControlFlow<()> {
    if let Effect::DraftFromSpellbook { book, .. } = effect {
        *book = None;
    }
    ControlFlow::Continue(())
}

/// Whether `effect` is a spellbook instruction with its list.
fn has_list(effect: &Effect) -> ControlFlow<()> {
    match effect {
        Effect::DraftFromSpellbook { book: Some(_), .. } => ControlFlow::Break(()),
        _ => ControlFlow::Continue(()),
    }
}

/// Whether `ability` holds a spellbook list or the card its source copied.
pub(crate) fn has_book(ability: &ResolvedAbility) -> bool {
    ability.context.copied_face.is_some()
        || visit_effect(&ability.effect, &mut has_list).is_break()
        || ability
            .mode_abilities
            .iter()
            .any(|mode| visit_ability_def(mode, &mut has_list).is_break())
        || ability.trigger_source.as_ref().is_some_and(source_has_book)
        || ability.child_links().any(|(_, child)| has_book(child))
}

/// Whether the triggers kept with a trigger's source hold a spellbook list.
pub(crate) fn source_has_book(source: &TriggerSourceContext) -> bool {
    source
        .trigger_entries
        .iter()
        .any(|entry| visit_trigger(entry.definition(), &mut has_list).is_break())
}

/// Removes the spellbook lists of `ability` and the card its source copied, for a player who may
/// not know its source.
pub(crate) fn clear_ability_books(ability: &mut ResolvedAbility) {
    ability.context.copied_face = None;
    let _ = effects_mut::visit_effect(&mut ability.effect, &mut clear_book);
    for mode in &mut ability.mode_abilities {
        let _ = effects_mut::visit_ability_def(mode, &mut clear_book);
    }
    if let Some(source) = ability.trigger_source.as_mut() {
        clear_source_books(source);
    }
    for (_, child) in ability.child_links_mut() {
        clear_ability_books(child);
    }
}

/// Removes the spellbook lists of the triggers kept with a trigger's source.
pub(crate) fn clear_source_books(source: &mut TriggerSourceContext) {
    for entry in &mut source.trigger_entries {
        let _ = effects_mut::visit_trigger(&mut entry.definition, &mut clear_book);
    }
}

/// Removes the spellbook lists of a copy effect, for a player who may not know its recipient.
pub(crate) fn clear_copied_books(values: &mut CopiableValues) {
    if visit_copiable_values(values, &mut draft_effect).is_break() {
        let _ = effects_mut::visit_copiable_values(values, &mut clear_book);
    }
}

/// `definition` without its spellbook lists, to match the form an older save holds. Lists
/// tell apart two abilities with the same text, so ordinary comparisons keep them.
pub(crate) fn ability_without_books(definition: &AbilityDefinition) -> Cow<'_, AbilityDefinition> {
    if visit_ability_def(definition, &mut draft_effect).is_continue() {
        return Cow::Borrowed(definition);
    }
    let mut definition = definition.clone();
    let _ = effects_mut::visit_ability_def(&mut definition, &mut clear_book);
    Cow::Owned(definition)
}

fn trigger_without_books(definition: &TriggerDefinition) -> Cow<'_, TriggerDefinition> {
    if visit_trigger(definition, &mut draft_effect).is_continue() {
        return Cow::Borrowed(definition);
    }
    let mut definition = definition.clone();
    let _ = effects_mut::visit_trigger(&mut definition, &mut clear_book);
    Cow::Owned(definition)
}

/// Whether two trigger lists are the same apart from their spellbook lists.
pub(crate) fn same_triggers_except_books(
    saved: &[TriggerDefinition],
    printed: &[TriggerDefinition],
) -> bool {
    saved.len() == printed.len()
        && saved
            .iter()
            .zip(printed)
            .all(|(saved, printed)| trigger_without_books(saved) == trigger_without_books(printed))
}

/// A definition of one kind that a card prints.
trait PrintedDefinition: Clone + PartialEq {
    fn each_effect(&mut self, edit: &mut dyn FnMut(&mut Effect));
    fn printed_on(face: &CardFace) -> &[Self];
}

macro_rules! printed_definition {
    ($definition:ty, $visit:ident, $field:ident) => {
        impl PrintedDefinition for $definition {
            fn each_effect(&mut self, edit: &mut dyn FnMut(&mut Effect)) {
                let _ = effects_mut::$visit(self, &mut |effect: &mut Effect| {
                    edit(effect);
                    ControlFlow::<()>::Continue(())
                });
            }

            fn printed_on(face: &CardFace) -> &[Self] {
                &face.$field
            }
        }
    };
}

printed_definition!(AbilityDefinition, visit_ability_def, abilities);
printed_definition!(TriggerDefinition, visit_trigger, triggers);
printed_definition!(StaticDefinition, visit_static, static_abilities);
printed_definition!(ReplacementDefinition, visit_replacement, replacements);

/// `definition` as every released version saved it: without a list, and with one selection,
/// because older saves write "draft" as "not random" and read it back as "choose".
fn as_saved<D: PrintedDefinition>(definition: &D) -> D {
    let mut definition = definition.clone();
    definition.each_effect(&mut |effect| {
        if let Effect::DraftFromSpellbook {
            book, selection, ..
        } = effect
        {
            *book = None;
            *selection = SpellbookSelection::Draft;
        }
    });
    definition
}

/// The spellbook instructions in `definition`.
fn drafts_in<D: PrintedDefinition>(definition: &D) -> Vec<Effect> {
    let mut drafts = Vec::new();
    definition.clone().each_effect(&mut |effect| {
        if matches!(effect, Effect::DraftFromSpellbook { .. }) {
            drafts.push(effect.clone());
        }
    });
    drafts
}

/// Whether `definition` holds a spellbook instruction without its list.
fn lacks_list<D: PrintedDefinition>(definition: &D) -> bool {
    drafts_in(definition)
        .iter()
        .any(|effect| matches!(effect, Effect::DraftFromSpellbook { book: None, .. }))
}

fn set_missing_list(effect: &mut Effect, list: &Arc<Vec<String>>) {
    if let Effect::DraftFromSpellbook { book, .. } = effect {
        book.get_or_insert_with(|| Arc::clone(list));
    }
}

/// Gives each instruction in `list` that has none the spellbook of the one of its `faces` that
/// prints the same definition. In a copy an unproven instruction gets an empty list, so that it
/// never uses the list of the object that wears the copy.
fn recover_definitions<'a, D: PrintedDefinition>(
    list: &mut Arc<Vec<D>>,
    in_copy: bool,
    faces: impl Fn(usize) -> Vec<&'a CardFace>,
) {
    if !list.iter().any(lacks_list) {
        return;
    }
    for (index, definition) in Arc::make_mut(list).iter_mut().enumerate() {
        if !lacks_list(definition) {
            continue;
        }
        let saved = as_saved(definition);
        let printed = faces(index)
            .into_iter()
            .find(|face| D::printed_on(face).iter().any(|own| as_saved(own) == saved))
            .map(|face| face.metadata.spellbook.clone());
        if let Some(book) = printed.or_else(|| in_copy.then(Vec::new)) {
            let book = Arc::new(book);
            definition.each_effect(&mut |effect| set_missing_list(effect, &book));
        }
    }
}

/// Recovers the lists in the values of a copy of the cards that `named` refers to. A trigger that
/// has its own printed origin uses only that card.
fn recover_copy<'a>(
    values: &mut CopiableValues,
    named: impl Iterator<Item = &'a PrintedCardRef>,
    db: &CardDatabase,
) {
    let named: Vec<_> = named
        .filter_map(|reference| db.get_face_by_printed_ref(reference))
        .collect();
    let faces = |_| named.clone();
    let origins = Arc::clone(&values.trigger_printed_origins);
    recover_definitions(&mut values.abilities, true, faces);
    recover_definitions(&mut values.trigger_definitions, true, |index| match origins
        .get(index)
        .and_then(Option::as_ref)
    {
        Some(origin) => db
            .get_face_by_printed_ref(&origin.printed_ref)
            .into_iter()
            .collect(),
        None => named.clone(),
    });
    recover_definitions(&mut values.static_definitions, true, faces);
    recover_definitions(&mut values.replacement_definitions, true, faces);
}

/// Whether `face` prints `saved`, itself or as an ability it grants.
fn prints_trigger(face: &CardFace, saved: &TriggerDefinition) -> bool {
    let saved = as_saved(saved);
    face.triggers.iter().any(|own| as_saved(own) == saved)
        || face.static_abilities.iter().any(|definition| {
            nodes::visit_static(definition, &mut |node| match node {
                DefinitionNode::Trigger(granted) if as_saved(granted) == saved => {
                    ControlFlow::Break(())
                }
                _ => ControlFlow::Continue(()),
            })
            .is_break()
        })
}

/// Gives `effect`, if it is an instruction without a list, the one that the same instruction has
/// in `drafts`, unless two of them disagree.
fn take_list(effect: &mut Effect, drafts: &[Effect]) {
    if !matches!(effect, Effect::DraftFromSpellbook { book: None, .. }) {
        return;
    }
    let mut lists = drafts.iter().filter_map(|draft| {
        let mut same = draft.clone();
        let _ = clear_book(&mut same);
        match draft {
            Effect::DraftFromSpellbook {
                book: Some(book), ..
            } if same == *effect => Some(book),
            _ => None,
        }
    });
    if let Some(book) = lists
        .next()
        .filter(|first| lists.all(|book| book == *first))
    {
        set_missing_list(effect, book);
    }
}

/// Edits every instruction of `ability`, in the modes it has not chosen yet too.
fn edit_instructions(ability: &mut ResolvedAbility, edit: &impl Fn(&mut Effect)) {
    let _ = effects_mut::visit_effect(&mut ability.effect, &mut |effect| {
        edit(effect);
        ControlFlow::<()>::Continue(())
    });
    for mode in &mut ability.mode_abilities {
        mode.each_effect(&mut |effect| edit(effect));
    }
    for (_, child) in ability.child_links_mut() {
        edit_instructions(child, edit);
    }
}

fn take_lists(ability: &mut ResolvedAbility, drafts: &[Effect]) {
    edit_instructions(ability, &|effect| take_list(effect, drafts));
}

/// Gives the instructions of `saved` the lists that they have in `current`.
pub(crate) fn take_definition_lists(saved: &mut TriggerDefinition, current: &TriggerDefinition) {
    if lacks_list(saved) {
        let drafts = drafts_in(current);
        saved.each_effect(&mut |effect| take_list(effect, &drafts));
    }
}

/// Gives the modes offered for `ability` the lists that its own copy of them has.
fn take_mode_lists(modes: &mut [AbilityDefinition], ability: &ResolvedAbility) {
    let drafts: Vec<_> = ability.mode_abilities.iter().flat_map(drafts_in).collect();
    for mode in modes {
        mode.each_effect(&mut |effect| take_list(effect, &drafts));
    }
}

/// The instructions of a copy's activated abilities that have a list.
fn listed_drafts(values: &CopiableValues) -> Vec<Effect> {
    let mut drafts: Vec<_> = values.abilities.iter().flat_map(drafts_in).collect();
    drafts.retain(|draft| {
        matches!(draft, Effect::DraftFromSpellbook { book: Some(book), .. } if !book.is_empty())
    });
    drafts
}

/// The copy effect that gave the source this ability.
pub(crate) fn copied_from(ability: &ResolvedAbility) -> Option<CopyEffectInstanceRef> {
    match ability.source_ability_provenance() {
        Some(AbilityProvenance::Characteristic(CharacteristicSetRef::Copied(copy))) => Some(copy),
        _ => None,
    }
}

/// An older save has no lists on its instructions. A printed card gets them back when its face is
/// refreshed, and otherwise uses its own spellbook. Copies have only this: the list of the card
/// that the save names for the ability, if that card prints it.
pub(crate) fn recover_spellbook_lists(state: &mut GameState, db: &CardDatabase) {
    let face = |reference: &PrintedCardRef| db.get_face_by_printed_ref(reference);
    let own_ref = |object: &GameObject| {
        object
            .base_printed_ref
            .clone()
            .or_else(|| object.printed_ref.clone())
    };

    // CR 702.140e: a mutated permanent has the abilities of every card in it.
    let piles: HashMap<u64, Vec<PrintedCardRef>> = state
        .objects
        .values()
        .filter_map(|object| {
            let components = object.merged_components.iter();
            Some((
                object.merge_layer_effect_id?,
                components
                    .filter_map(|id| own_ref(state.objects.get(id)?))
                    .collect(),
            ))
        })
        .collect();

    for (_, object) in state.objects.iter_mut() {
        let own: Vec<_> = own_ref(object)
            .as_ref()
            .and_then(face)
            .into_iter()
            .collect();
        let faces = |_| own.clone();
        let copy = object.is_token;
        recover_definitions(&mut object.base_abilities, copy, faces);
        recover_definitions(&mut object.base_trigger_definitions, copy, faces);
        recover_definitions(&mut object.base_static_definitions, copy, faces);
        recover_definitions(&mut object.base_replacement_definitions, copy, faces);
        for attribute in &mut object.chosen_attributes {
            if let ChosenAttribute::CopiableSnapshot(snapshot) = attribute {
                let LatchedCopiableSnapshot { values, display } = snapshot.as_mut();
                recover_copy(values, display.printed_ref.iter(), db);
            }
        }
    }

    let mut drafts_by_copy = HashMap::new();
    for effect in state.transient_continuous_effects.iter_mut() {
        for (modification_index, modification) in effect.modifications.iter_mut().enumerate() {
            let ContinuousModification::CopyValues { values, display } = modification else {
                continue;
            };
            let components = piles.get(&effect.id).into_iter().flatten();
            recover_copy(values, display.printed_ref.iter().chain(components), db);
            drafts_by_copy.insert(
                CopyEffectInstanceRef {
                    continuous_effect_id: effect.id,
                    modification_index,
                },
                listed_drafts(values),
            );
        }
    }

    // CR 113.7a: an activation names the copy effect that its ability came from.
    let recover_activation = |ability: &mut ResolvedAbility| {
        if let Some(drafts) = copied_from(ability).and_then(|copy| drafts_by_copy.get(&copy)) {
            take_lists(ability, drafts);
        }
    };
    // CR 602.2b + CR 601.2h: an announced activation can still be paying its costs.
    for owner in PendingCastOwner::ALL {
        state.edit_pending_cast_at(owner, |pending| recover_activation(&mut pending.ability));
    }
    if let Some(pending) = state
        .payment_transaction
        .as_deref_mut()
        .and_then(|transaction| transaction.base_waiting_for.pending_cast_mut())
    {
        recover_activation(&mut pending.ability);
    }

    let recover = |ability: &mut ResolvedAbility| {
        if ability.trigger_source.is_some() {
            recover_trigger(ability, db);
        } else {
            recover_activation(ability);
        }
    };
    state.for_each_loop_ability_carrier_mut(&mut |_, ability| recover(ability));
    state
        .resolution_stack
        .paused_abilities_mut()
        .for_each(recover);

    // CR 603.3c: a modal trigger keeps its modes beside its ability until they are chosen, and the
    // open choice has a copy of them.
    state.for_each_pending_trigger_mut(&mut |pending| {
        take_mode_lists(&mut pending.mode_abilities, &pending.ability);
    });
    let open_choice = matches!(
        &state.waiting_for,
        WaitingFor::AbilityModeChoice { mode_abilities, is_activated: false, .. }
            if mode_abilities.iter().any(lacks_list)
    );
    if let Some(pending) = state.pending_trigger.clone().filter(|_| open_choice) {
        state.edit_waiting_for(|waiting_for| {
            if let WaitingFor::AbilityModeChoice { mode_abilities, .. } = waiting_for {
                take_mode_lists(mode_abilities, &pending.ability);
            }
        });
    }
}

/// Gives a waiting or paused trigger the list of the card that prints it.
fn recover_trigger(ability: &mut ResolvedAbility, db: &CardDatabase) {
    let Some(source) = ability.trigger_source.as_ref() else {
        return;
    };
    // A printed card's own trigger uses its source's spellbook, as it always did.
    let printed_card = !source.is_token
        && matches!(
            ability.source_ability_provenance(),
            Some(AbilityProvenance::Characteristic(CharacteristicSetRef::Own))
        );
    if printed_card || source.face_down || !lacks_book(ability) {
        return;
    }
    // CR 113.7a + CR 400.7: a trigger can outlive the copy that produced it, so its list
    // comes from the card its saved record names, never from what the source is now.
    let named = match ability
        .trigger_definition_ref
        .as_ref()
        .map(|def| &def.occurrence)
    {
        Some(TriggerDefinitionOccurrenceRef::CopiedValue {
            printed_origin: Some(origin),
            ..
        }) => Some(&origin.printed_ref),
        _ => source.printed_ref.as_ref(),
    };
    let printed = named.and_then(|reference| db.get_face_by_printed_ref(reference));
    let saved = ability.triggered_definition();
    let book = match (printed, saved) {
        (Some(printed), Some(saved)) if prints_trigger(printed, saved) => {
            printed.metadata.spellbook.clone()
        }
        // A copy of something without a spellbook drafts nothing. Any other copy is refused.
        _ if copied_from(ability).is_some()
            && (named.is_none()
                || printed.is_some_and(|face| face.metadata.spellbook.is_empty())) =>
        {
            let empty = Arc::default();
            edit_instructions(ability, &|effect| set_missing_list(effect, &empty));
            return;
        }
        _ => return,
    };
    let book = Arc::new(book);
    let mut drafts = saved.map(drafts_in).unwrap_or_default();
    for draft in &mut drafts {
        set_missing_list(draft, &book);
    }
    take_lists(ability, &drafts);
}

/// The list of an instruction that reaches resolution without one, by the same rule as
/// [`recover_spellbook_lists`]. An older save can hold a copy's ability in a record that the load
/// does not walk, such as a trigger latched in a zone change that is still in progress.
fn recovered_book(state: &GameState, ability: &ResolvedAbility) -> Option<Arc<Vec<String>>> {
    let mut ability = ability.clone();
    if ability.trigger_source.is_some() {
        recover_trigger(&mut ability, state.card_db.as_deref()?);
    } else {
        let copy = copied_from(&ability)?;
        let effect = state
            .transient_continuous_effects
            .iter()
            .find(|effect| effect.id == copy.continuous_effect_id)?;
        let ContinuousModification::CopyValues { values, .. } =
            effect.modifications.get(copy.modification_index)?
        else {
            return None;
        };
        take_lists(&mut ability, &listed_drafts(values));
    }
    match ability.effect {
        Effect::DraftFromSpellbook { book, .. } => book,
        _ => None,
    }
}

/// A waiting or paused trigger of a copy whose list [`recover_spellbook_lists`] could not prove
/// would silently draft nothing or from a wrong list, so its save is not loaded.
pub(crate) fn refuse_unproven_copy_triggers(
    state: &GameState,
) -> Result<(), PersistedRestoreError> {
    let resolving = state
        .resolving_stack_entry
        .as_ref()
        .and_then(|entry| entry.ability());
    let mut refused = None;
    let mut check = |ability: &ResolvedAbility| {
        let Some(source) = ability.trigger_source.as_ref() else {
            return;
        };
        if !source.face_down && copied_from(ability).is_some() && lacks_book(ability) {
            refused.get_or_insert_with(|| {
                PersistedRestoreError::RehydrationFailed(format!(
                    "the spellbook of {} can't be determined from this older save, so the game can't be loaded",
                    source.lki.name,
                ))
            });
        }
    };
    state.for_each_loop_ability_carrier(&mut |_, ability| {
        if !resolving.is_some_and(|entry| std::ptr::eq(entry, ability)) {
            check(ability);
        }
    });
    state.resolution_stack.paused_abilities().for_each(check);
    refused.map_or(Ok(()), Err)
}

/// Resolve [`Effect::DraftFromSpellbook`]: pick from the instruction's
/// spellbook list per its [`SpellbookSelection`] — raise the controller's choice
/// over a random three-card offer (`Draft`) or the whole book (`Chosen`), or
/// conjure a random entry immediately (`Random`). With an empty list (no
/// spellbook data) the draft is a no-op.
pub fn resolve(
    state: &mut GameState,
    ability: &ResolvedAbility,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    let Effect::DraftFromSpellbook {
        destination,
        tapped,
        selection,
        book,
    } = &ability.effect
    else {
        return Err(EffectError::MissingParam("DraftFromSpellbook".to_string()));
    };

    let own_book = || {
        Some(Arc::new(
            state.objects.get(&ability.source_id)?.spellbook.clone(),
        ))
    };
    let list = match state.copied_card_data {
        CopiedCardData::BroughtByAbility => book.clone().or_else(|| recovered_book(state, ability)),
        CopiedCardData::HeldByPermanent => None,
    };
    let Some(spellbook) = list.or_else(own_book).filter(|book| !book.is_empty()) else {
        // A draft that delivers nothing publishes no created referent, so a
        // following "it" (the exile rider's `TargetFilter::LastCreated`) cannot
        // reach an object an earlier instruction created. The producer
        // convention of `conjure.rs` / `token.rs`: the ledger is ASSIGNED, never
        // left stale.
        state.last_created_token_ids = Vec::new();
        events.push(GameEvent::EffectResolved {
            kind: EffectKind::from(&ability.effect),
            source_id: ability.source_id,
            subject: None,
        });
        return Ok(());
    };

    let options = match selection {
        // "conjure a random card from ~'s spellbook": the engine picks one
        // uniformly at random and conjures it immediately, instead of pausing
        // for the controller to choose. It shares the card-creation path
        // (`complete_draft`) with the interactive selections.
        SpellbookSelection::Random => {
            let index = state
                .rng
                .draw(RandomDraw::Outcome)
                .random_range(0..spellbook.len());
            let card = spellbook[index].clone();
            return complete_draft(
                state,
                ability.controller,
                ability.source_id,
                &spellbook,
                &card,
                *destination,
                *tapped,
                events,
            );
        }
        // "conjure a card of your choice from ~'s spellbook": the whole book.
        SpellbookSelection::Chosen => Arc::unwrap_or_clone(spellbook),
        // "draft a card from ~'s spellbook": a random three-card offer.
        SpellbookSelection::Draft => draft_offer(state, &spellbook),
    };

    // Digital-only Alchemy spellbook choice: pause for the controller to choose
    // one card from the offer.
    state.set_waiting_for(WaitingFor::SpellbookDraft {
        player: ability.controller,
        source_id: ability.source_id,
        options,
        destination: *destination,
        tapped: *tapped,
    });
    Ok(())
}

/// Digital-only Alchemy (no CR entry): the cards a draft shows — up to
/// [`SPELLBOOK_DRAFT_OFFER_SIZE`] entries sampled at random without
/// replacement. MTGJSON spellbook entries are distinct names (`jq '.data |
/// to_entries[] | .value[0] as $f | select($f.relatedCards.spellbook) |
/// [.key, ($f.relatedCards.spellbook | length), ($f.relatedCards.spellbook |
/// unique | length)]'` over `AtomicCards.json` shows equal counts), so the
/// offer holds distinct cards.
fn draft_offer(state: &mut GameState, spellbook: &[String]) -> Vec<String> {
    spellbook
        .choose_multiple(
            state.rng.draw(RandomDraw::Outcome),
            SPELLBOOK_DRAFT_OFFER_SIZE.min(spellbook.len()),
        )
        .cloned()
        .collect()
}

/// Complete a spellbook draft once the controller has chosen `card`: conjure the
/// chosen card into `destination`. `card` must be one of the offered `options`.
#[allow(clippy::too_many_arguments)]
pub fn complete_draft(
    state: &mut GameState,
    controller: crate::types::player::PlayerId,
    source_id: crate::types::identifiers::ObjectId,
    options: &[String],
    card: &str,
    destination: Zone,
    tapped: bool,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    if !options.iter().any(|name| name == card) {
        return Err(EffectError::InvalidParam(format!(
            "{card} is not in the offered spellbook"
        )));
    }

    if matches!(state.waiting_for, WaitingFor::SpellbookDraft { .. }) {
        state.set_waiting_for(WaitingFor::Priority { player: controller });
    }
    if destination == Zone::Battlefield {
        let entrant = super::conjure::named_battlefield_entrant(state, controller, card);
        crate::game::zone_pipeline::propose_outside_game_card_entry(
            state, source_id, controller, entrant, tapped, events,
        );
        return Ok(());
    }

    // Conjure the chosen card — one copy — into the destination, reusing the
    // single card-creation authority.
    let conjure = ResolvedAbility::new(
        Effect::Conjure {
            cards: vec![ConjureCard {
                source: ConjureSource::Named {
                    name: card.to_string(),
                },
                count: QuantityExpr::Fixed { value: 1 },
            }],
            destination,
            tapped,
            library_position: None,
            library_players: None,
        },
        Vec::new(),
        source_id,
        controller,
    );
    super::conjure::resolve_with_named_card(
        state,
        &conjure,
        crate::types::events::ConjuredCardName::Secret,
        events,
    )
}
