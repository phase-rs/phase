use crate::game::game_object::{GameObject, ObjectIncarnationRefExt};
use crate::types::events::GameEvent;
use crate::types::game_state::GameState;
use crate::types::identifiers::{ObjectId, ObjectIncarnationRef};
use crate::types::keywords::Keyword;
use crate::types::object_data::BackFaceData;
use crate::types::proposed_event::CopiedFaceUp;
use crate::types::resolved_commands::{
    ResolvedObjectTransformCommand, ResolvedObjectTransformReplayInvariantError,
};
use crate::types::zones::Zone;

use super::engine::{EngineError, PriorityAnnouncementFacadeAccess, PriorityPrincipal};
use super::printed_cards::swap_object_faces;

/// An engine-authored transform announcement for Priority preflight. The
/// permanent identity remains private to the transform authority until facade
/// conversion reconstructs the ordinary reducer primer.
pub(in crate::game) struct PriorityTransformAnnouncement {
    object_id: ObjectId,
}

impl PriorityTransformAnnouncement {
    fn new(object_id: ObjectId) -> Self {
        Self { object_id }
    }

    pub(in crate::game) fn object_id(
        &self,
        _access: &PriorityAnnouncementFacadeAccess,
    ) -> ObjectId {
        self.object_id
    }
}

/// CR 701.27a + CR 702.145b + CR 702.145e: why a permanent transforms. A daybound or
/// nightbound permanent "can't transform except due to its" daybound or nightbound ability.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransformCause {
    /// CR 701.27a: a spell, ability, or player action instructs the transform.
    Instruction,
    /// CR 702.145b + CR 702.145c + CR 702.145e + CR 702.145f: the permanent's own daybound
    /// or nightbound ability transforms it for the game's day/night designation.
    DayNightDesignation,
}

/// What turns a battlefield permanent to its other face.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FaceSwap {
    /// CR 701.27a: it transforms.
    Transform(TransformCause),
    /// CR 712.11a: it enters the battlefield transformed, which isn't transforming.
    EnterBackFaceUp,
}

/// CR 701.27 + CR 710.4 + CR 713.1c + CR 702.145b + CR 702.145e: whether a battlefield
/// permanent can transform rather than silently ignoring an ordinary instruction.
pub(in crate::game) fn can_transform(state: &GameState, object_id: ObjectId) -> bool {
    let Some(object) = state.objects.get(&object_id) else {
        return false;
    };
    object.zone == Zone::Battlefield
        && object.back_face.is_some()
        && !transform_instruction_is_noop(
            state,
            object_id,
            FaceSwap::Transform(TransformCause::Instruction),
        )
}

/// CR 702.145b + CR 702.145e: daybound and nightbound each say "This permanent can't
/// transform except due to its" own ability. CR 712.11a: entering transformed isn't a
/// transform, so neither restricts it.
fn designation_forbids(object: &GameObject, swap: FaceSwap) -> bool {
    match swap {
        FaceSwap::Transform(TransformCause::Instruction) => {
            object.has_keyword(&Keyword::Daybound) || object.has_keyword(&Keyword::Nightbound)
        }
        FaceSwap::Transform(TransformCause::DayNightDesignation) | FaceSwap::EnterBackFaceUp => {
            false
        }
    }
}

/// CR 701.27 + CR 710.4 + CR 713.1c: Whether a transform instruction is a
/// silent no-op after its subject is known to be a battlefield permanent.
fn transform_instruction_is_noop(state: &GameState, object_id: ObjectId, swap: FaceSwap) -> bool {
    let object = state
        .objects
        .get(&object_id)
        .expect("transform subject was validated before checking eligibility");
    crate::game::static_abilities::object_has_static_other(state, object_id, "CantTransform")
        // `merge_kind` distinguishes meld from a two-component mutate pile.
        || object.merge_kind == Some(crate::game::game_object::MergeKind::Meld)
        // Flip cards retain their alternate face in `back_face` but never
        // transform; `is_flip_permanent` is the canonical discriminator.
        || object.flipped
        || crate::game::flip::is_flip_permanent(object)
        || !other_face_is_transform_destination(object)
        // CR 702.145b + CR 702.145e: ordinary instructions cannot turn a designation-bound face.
        || designation_forbids(object, swap)
}

/// CR 701.27a + CR 701.27d + CR 701.27e: whether `back_face` holds a face this
/// permanent can transform into: a physical other face (`is_double_faced_permanent` —
/// so not a Room copy's layout-less half (CR 709.5b), a single-faced card's
/// alternative characteristics, a face-down stash (CR 712.12a) or a specialize stash;
/// a merged permanent by its CR 731.2i reading) that isn't an instant or sorcery
/// face. An absent `back_face` is left to the callers' own 'no back face' handling
/// and so is not judged here.
fn other_face_is_transform_destination(object: &crate::game::game_object::GameObject) -> bool {
    use crate::types::card_type::CoreType;
    let Some(face) = object.back_face.as_ref() else {
        return true;
    };
    // CR 701.27a + CR 701.27d: only a permanent represented by a double-faced token or a
    // double-faced card has an other face to turn to — the identity authority, which reads
    // the object's own state, so a copy effect can't make a single-faced permanent
    // transformable.
    let physical_other_face = is_double_faced_permanent(object);
    // CR 701.27e: transforming into an instant or sorcery face does nothing.
    let instant_or_sorcery_face = face
        .card_types
        .core_types
        .iter()
        .any(|core| matches!(core, CoreType::Instant | CoreType::Sorcery));
    physical_other_face && !instant_or_sorcery_face
}

/// CR 709 / CR 710 / CR 716 / CR 721 / CR 723: whether a stored face's layout marks a
/// single-faced card's alternative characteristics (split half, flip half, Adventure, Omen,
/// prepare spell) kept in the `back_face` slot. Such a card is not double-faced, and a token
/// copy of it carries those characteristics as copiable values (CR 709.5b, CR 723.2b).
fn layout_is_single_faced_alternative(layout: Option<crate::types::card::LayoutKind>) -> bool {
    use crate::types::card::LayoutKind;
    match layout {
        Some(
            LayoutKind::Split
            | LayoutKind::Flip
            | LayoutKind::Adventure
            | LayoutKind::Omen
            | LayoutKind::Prepare,
        ) => true,
        Some(LayoutKind::Single | LayoutKind::Transform | LayoutKind::Modal | LayoutKind::Meld)
        | None => false,
    }
}

/// CR 712.1 + CR 111.10i: the other face of a double-faced card or double-faced token, as the
/// engine stores it in `back_face` — `None` when the object is not double-faced, or when its
/// `back_face` holds something other than an other face.
///
/// Reads only the object's own state (its stored face, its own status, its printed type
/// line), never copy-modified values, so a Layer-1 copy effect does not change the answer.
///
/// [`is_double_faced_permanent`] reads this for unmerged permanents, so the face-down guard, mass
/// transform and copying share one identity. A front-face-up Incubator token stores its
/// Phyrexian face with no layout, and is double-faced (CR 111.10i).
pub(crate) fn stored_double_face(obj: &GameObject) -> Option<&BackFaceData> {
    use crate::game::game_object::MergeKind;
    match obj.merge_kind {
        // CR 731.2i: a merged permanent is not a double-faced permanent even if it contains
        // double-faced components.
        Some(MergeKind::Mutate | MergeKind::Augment) => None,
        // CR 713.1 + CR 713.7: a melded permanent isn't double-faced, but like one it can't be
        // turned face down, so it keeps its own stored-face reading.
        Some(MergeKind::Meld) | None => own_stored_double_face(obj),
    }
}

/// CR 712.1 + CR 111.10i: the gates of [`stored_double_face`] that read one object's own
/// stored face and status, leaving out its merge structure. [`is_double_faced_permanent`]'s
/// merged arm reads them for the survivor component of a merged permanent.
fn own_stored_double_face(obj: &GameObject) -> Option<&BackFaceData> {
    use crate::types::card::LayoutKind;
    let face = obj.back_face.as_ref()?;
    // CR 708.2 + CR 712.12a + CR 731.2e: a face-down component's stored face is
    // its face-down stash, even if the topmost component makes the pile face up.
    if obj.is_face_down_component() {
        return None;
    }
    // Specialize (digital-only, no CR rule): the stash is the face before specializing.
    if obj.specialized_color.is_some() {
        return None;
    }
    // CR 710.4: a flipped permanent's `back_face` is its flip stash.
    if obj.flipped {
        return None;
    }
    // CR 709.5b: a Room's other half is a copiable value of a single-faced card. A token copy
    // stores it with no layout, so the printed type line is the discriminator — unless the
    // token stores the half beside its other face (CR 707.8a).
    if obj.double_faced_token_alternative.is_none()
        && crate::game::room::has_shared_type_line(&obj.base_card_types)
    {
        return None;
    }
    // CR 712.1 + CR 716.2c / CR 721.2c: a `Single` layout names a single-faced card. Its writer
    // is `casting::swap_to_alternative_spell_face`: while an Adventure or Omen spell is on the
    // stack its stored slot holds the card's normal face (CR 716.3b / CR 721.3b), and that card
    // is one single-faced card. The card database stores `None` for a single-faced card
    // (`back_face_for_card_face_with_printed_ref`); that `None` is classified double-faced
    // below, which fails closed, and no oracle id in the current card export reaches that
    // fallback (every two-face oracle id has a mapped layout).
    if face.layout_kind == Some(LayoutKind::Single) {
        return None;
    }
    if layout_is_single_faced_alternative(face.layout_kind) {
        return None;
    }
    Some(face)
}

/// Enumerates controlled transformable battlefield permanents as Priority
/// primers. `can_transform` is shared with the reducer so accepted primers
/// always perform the advertised face change.
pub(in crate::game) fn priority_transform_announcements(
    state: &GameState,
    principal: &PriorityPrincipal,
) -> Vec<PriorityTransformAnnouncement> {
    state
        .battlefield
        .iter()
        .copied()
        .filter(|object_id| {
            state
                .objects
                .get(object_id)
                .is_some_and(|object| object.controller == principal.semantic_holder())
                && can_transform(state, *object_id)
        })
        .map(PriorityTransformAnnouncement::new)
        .collect()
}

/// CR 701.27a: an ordinary transform instruction.
///
/// Toggles `obj.transformed`, swaps current characteristics with back_face data,
/// emits `GameEvent::Transformed`, and marks layers dirty.
///
/// Returns an error if the object has no back face (not a DFC).
pub fn transform_permanent(
    state: &mut GameState,
    object_id: ObjectId,
    events: &mut Vec<GameEvent>,
) -> Result<(), EngineError> {
    transform_permanent_with_cause(state, object_id, TransformCause::Instruction, events)
}

/// CR 701.27a + CR 702.145b + CR 702.145e: transform for the supplied cause.
pub fn transform_permanent_with_cause(
    state: &mut GameState,
    object_id: ObjectId,
    cause: TransformCause,
    events: &mut Vec<GameEvent>,
) -> Result<(), EngineError> {
    if !face_swap_subject(state, object_id, FaceSwap::Transform(cause))? {
        return Ok(());
    }

    // CR 613.7g + CR 731.2i: a double-faced permanent receives a new timestamp each time it
    // transforms; a merged permanent is not a double-faced permanent, so it keeps its
    // timestamp, and its merge effect keeps the time the objects merged (CR 731.2a,
    // `merge::rederive_merge_layer_effect`). The no-op returns above draw none either.
    if stored_double_face(&state.objects[&object_id]).is_some() {
        let ts = state.next_timestamp();
        state.objects.get_mut(&object_id).unwrap().timestamp = ts;
    }
    let obj = state.objects.get_mut(&object_id).unwrap();
    // CR 701.27g: Track successful transforms/conversions to ignore stale
    // self-transform instructions from abilities already on the stack.
    obj.transformation_count = obj.transformation_count.wrapping_add(1);

    swap_displayed_face(state, object_id);
    events.push(GameEvent::Transformed { object_id });

    Ok(())
}

/// CR 712.11a + CR 702.145b: Turn a permanent that is entering the battlefield
/// "transformed" back face up. It enters that way rather than transforming
/// (CR 701.27a), so it keeps its entry timestamp (CR 613.7d), counts no
/// CR 701.27g transform, and emits no `GameEvent::Transformed`.
pub(crate) fn enter_back_face_up(
    state: &mut GameState,
    object_id: ObjectId,
) -> Result<(), EngineError> {
    if !face_swap_subject(state, object_id, FaceSwap::EnterBackFaceUp)? {
        return Ok(());
    }
    swap_displayed_face(state, object_id);
    Ok(())
}

/// Whether a battlefield permanent turns to its other face: `false` when a
/// face-swap instruction is a silent no-op for it.
fn face_swap_subject(
    state: &GameState,
    object_id: ObjectId,
    swap: FaceSwap,
) -> Result<bool, EngineError> {
    let obj = state
        .objects
        .get(&object_id)
        .ok_or_else(|| EngineError::InvalidAction("Object not found".to_string()))?;

    if obj.zone != Zone::Battlefield {
        return Err(EngineError::InvalidAction(
            "Only permanents on the battlefield can transform".to_string(),
        ));
    }

    // A blocked, melded, or flip permanent ignores the instruction before a
    // meld result's intentionally absent back-face payload is inspected.
    if transform_instruction_is_noop(state, object_id, swap) {
        return Ok(false);
    }
    if obj.back_face.is_none() {
        return Err(EngineError::InvalidAction(
            "Card has no back face".to_string(),
        ));
    }
    Ok(true)
}

/// CR 701.27a + CR 707.2 + CR 613.1: turns `obj` to its other face through
/// `swap_object_faces`, which stores the face turned away as its copiable values
/// and keeps the stored slot's layout, so the permanent stays a double-faced
/// permanent on every face (CR 712.15). Orientation: toggles `transformed`;
/// copying reads the orientation through `face_up`.
///
/// Journals the swap with the object's settled timestamp and transformation count.
fn swap_displayed_face(state: &mut GameState, object_id: ObjectId) {
    let obj = state.objects.get_mut(&object_id).unwrap();
    swap_object_faces(obj);
    obj.transformed = !obj.transformed;
    // CR 731.2i + CR 731.2a: the turned component determines new merge values.
    crate::game::merge::rederive_merge_layer_effect(state, object_id);
    let obj = state.objects.get_mut(&object_id).unwrap();

    let reference = ObjectIncarnationRef::from_object(obj);
    let resulting_transformed = obj.transformed;
    let resulting_timestamp = obj.timestamp;
    let resulting_transformation_count = obj.transformation_count;

    crate::game::layers::mark_layers_full(state);

    // CR 734: journal the settled face swap through its owning family. Every
    // no-op guard returned before the swap, so only a swap that actually changed
    // the displayed face is recorded.
    let cause = state.current_or_begin_rules_execution_node();
    state
        .resolved_rules_journal
        .record_object_transform(ResolvedObjectTransformCommand {
            object: reference,
            expected_old_transformed: !resulting_transformed,
            resulting_transformed,
            resulting_timestamp,
            resulting_transformation_count,
            cause,
        })
        .expect("resolved transform must have a live journal cause");
}

/// CR 701.27a + CR 613.7g: Apply one exact already-resolved transform.
///
/// This installs the recorded face swap, displayed-face flag, transformation count, and
/// the recorded timestamp: a new one for a double-faced permanent, the unchanged one for a
/// merged permanent (CR 613.7g + CR 731.2i). It re-runs none of `transform_permanent`'s CR 701.27
/// eligibility guards — those decided at resolve time, and a command only
/// exists because the transform actually happened.
pub fn apply_resolved_transform(
    state: &mut GameState,
    command: &ResolvedObjectTransformCommand,
) -> Result<(), ResolvedObjectTransformReplayInvariantError> {
    let object = state.objects.get(&command.object.object_id).ok_or(
        ResolvedObjectTransformReplayInvariantError::UnknownObject(command.object.object_id),
    )?;
    let found = ObjectIncarnationRef::from_object(object);
    if found != command.object {
        return Err(ResolvedObjectTransformReplayInvariantError::StaleObject {
            expected: command.object,
            found,
        });
    }
    if object.transformed != command.expected_old_transformed {
        return Err(
            ResolvedObjectTransformReplayInvariantError::TransformedPreconditionMismatch {
                expected: command.expected_old_transformed,
                found: object.transformed,
            },
        );
    }
    if object.back_face.is_none() {
        return Err(
            ResolvedObjectTransformReplayInvariantError::MissingBackFace(command.object.object_id),
        );
    }

    let obj = state
        .objects
        .get_mut(&command.object.object_id)
        .expect("validated transform command object remains live");
    swap_object_faces(obj);
    obj.transformed = command.resulting_transformed;
    obj.timestamp = command.resulting_timestamp;
    obj.transformation_count = command.resulting_transformation_count;
    // CR 731.2i + CR 731.2a: replay derives the same merge values at its timestamp.
    crate::game::merge::rederive_merge_layer_effect(state, command.object.object_id);

    // CR 613.7g + CR 731.2i: install the timestamp execution recorded (new for a
    // double-faced permanent, unchanged for a merged one) rather than drawing one,
    // and carry the allocator past it.
    state.adopt_replayed_timestamp(command.resulting_timestamp);

    crate::game::layers::mark_layers_full(state);

    Ok(())
}

/// CR 712.6c/d/e: which face of a double-faced permanent is up — the copy capture's reader of the
/// `transformed` / `modal_back_face` pair. `modal_back_face` records a modal card cast or
/// played back face up (CR 712.8b, CR 712.9), and every transform toggles `transformed`
/// (`swap_displayed_face`), so a modal card cast as its back face and then transformed —
/// Valentin, Dean of the Vein cast as Lisette, Dean of the Root, then Moonmist ("Transform
/// all Humans.", CR 712.7) — shows its front face with both set.
pub(crate) fn face_up(obj: &GameObject) -> CopiedFaceUp {
    match (obj.transformed, obj.modal_back_face) {
        (false, false) | (true, true) => CopiedFaceUp::Front,
        (true, false) => CopiedFaceUp::TransformedBack,
        (false, true) => CopiedFaceUp::ModalBack,
    }
}

/// CR 701.27h: a "transformed permanent" is a double-faced permanent on the battlefield with
/// its back face up. It composes the orientation authority ([`face_up`]) with the double-faced
/// identity authority ([`is_double_faced_permanent`]), so a modal double-faced card cast back
/// face up — Valentin, Dean of the Vein cast as Lisette, Dean of the Root — is one, and a
/// permanent with its front face up never is, even after it transformed. Callers check the
/// battlefield zone themselves (a filter's zone scope); this reads the object's face only.
pub(crate) fn is_transformed_permanent(obj: &GameObject) -> bool {
    // CR 701.27h + CR 731.2i: a melded or merged permanent is never a transformed permanent,
    // even if it has components that are back face up.
    if obj.merge_kind.is_some() {
        return false;
    }
    match face_up(obj) {
        // CR 701.27h: a permanent with its front face up never is, even after transforming.
        CopiedFaceUp::Front => false,
        // CR 701.27a: `transformed` is written only by a transform or entry back face up,
        // which needs a transform destination (`face_swap_subject`), or by a TransformedBack
        // token copy, a double-faced token (CR 707.8a).
        CopiedFaceUp::TransformedBack => true,
        // CR 709.3 + CR 709.5d: `modal_back_face` also records a split card's right half —
        // a Room cast as its right half keeps it on the battlefield (`room::live_face_door`).
        // CR 712.1: only a double-faced card has a face on each side; a Room is one split card (CR 709.2).
        CopiedFaceUp::ModalBack => is_double_faced_permanent(obj),
    }
}

/// CR 712.13 + CR 713.7 + CR 731.2j: True when `obj` is a double-faced permanent
/// (a transform/modal DFC, a meld card, or a double-faced token) or a melded permanent —
/// none of which can be turned face down. Used by `effects::turn_face_down` to
/// enforce the no-op, by mass transform, and by presentation adapters that need
/// the engine's authoritative "is this permanent double-faced?" answer instead
/// of re-deriving one.
///
/// For an unmerged permanent it delegates to [`stored_double_face`], the one
/// face identity copying and the transform stash share. That keys on what
/// `back_face` holds rather than on `back_face.is_some()`, so single-faced
/// layouts that may legally be turned face down — Adventure, Omen, Split, Flip,
/// prepare — are NOT blocked: CR 710 flip cards in particular put their
/// alternative half in the same `back_face` slot. A transform keeps the stored
/// face's layout (`swap_object_faces`), so a double-faced permanent stays one on
/// either face and after any number of transforms.
pub fn is_double_faced_permanent(obj: &crate::game::game_object::GameObject) -> bool {
    use crate::game::game_object::MergeKind;
    match obj.merge_kind {
        // CR 713.7: a melded permanent can't be turned face down.
        Some(MergeKind::Meld) => true,
        // CR 731.2j: a merged permanent keeps its own reading of a double-faced component.
        Some(MergeKind::Mutate | MergeKind::Augment) => {
            // CR 731.2e + CR 731.2i + CR 731.2j: the survivor retains its own face identity
            // wherever it sits in the pile; its status is distinct from the topmost's.
            own_stored_double_face(obj).is_some()
        }
        // CR 712.13 + CR 707.8a + CR 701.27a: the same face identity copying and the
        // transform stash use, so a permanent stays double-faced on either face, after any
        // number of transforms, and as a token copy.
        None => stored_double_face(obj).is_some(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::game_object::BackFaceData;
    use crate::game::object_reads::Reader;
    use crate::game::zones::create_object;
    use crate::parser::oracle_ir::diagnostic::OracleDiagnostic;
    use crate::types::card_type::{CardType, CoreType};
    use crate::types::identifiers::CardId;
    use crate::types::keywords::Keyword;
    use crate::types::mana::ManaColor;
    use crate::types::player::PlayerId;
    use crate::types::zones::Zone;
    use std::sync::Arc;

    fn setup_dfc(state: &mut GameState) -> ObjectId {
        let id = create_object(
            state,
            CardId(1),
            PlayerId(0),
            "Werewolf Front".to_string(),
            Zone::Battlefield,
        );
        let obj = state.objects.get_mut(&id).unwrap();
        obj.set_power(Some(2));
        obj.set_toughness(Some(3));
        obj.set_copiable_base_power(Some(2));
        obj.set_copiable_base_toughness(Some(3));
        obj.card_types = CardType {
            supertypes: vec![],
            core_types: vec![CoreType::Creature],
            subtypes: vec!["Human".to_string(), "Werewolf".to_string()],
        };
        obj.base_card_types = obj.card_types.clone();
        obj.keywords = vec![Keyword::Vigilance];
        obj.base_keywords = vec![Keyword::Vigilance];
        obj.abilities = Arc::new(vec![crate::types::ability::AbilityDefinition::new(
            crate::types::ability::AbilityKind::Spell,
            crate::types::ability::Effect::Unimplemented {
                name: "FrontAbility".to_string(),
                description: None,
            },
        )]);
        obj.base_abilities = Arc::clone(&obj.abilities);
        obj.color = vec![ManaColor::Green];
        obj.base_color = vec![ManaColor::Green];
        obj.parse_warnings = vec![OracleDiagnostic::IgnoredRemainder {
            text: "front diagnostic".to_string(),
            parser: "transform_test".to_string(),
            line_index: 0,
        }];

        obj.back_face = Some(BackFaceData {
            is_swap_snapshot: false,
            trigger_printed_origins: Vec::new(),
            name: "Werewolf Back".to_string(),
            power: Some(4),
            toughness: Some(4),
            loyalty: None,
            printed_loyalty: None,
            defense: None,
            card_types: CardType {
                supertypes: vec![],
                core_types: vec![CoreType::Creature],
                subtypes: vec!["Werewolf".to_string()],
            },
            mana_cost: crate::types::mana::ManaCost::default(),
            keywords: vec![Keyword::Trample],
            abilities: vec![crate::types::ability::AbilityDefinition::new(
                crate::types::ability::AbilityKind::Spell,
                crate::types::ability::Effect::Unimplemented {
                    name: "BackAbility".to_string(),
                    description: None,
                },
            )],
            trigger_definitions: Default::default(),
            replacement_definitions: Default::default(),
            static_definitions: Default::default(),
            color: vec![ManaColor::Green, ManaColor::Red],
            printed_ref: None,
            modal: None,
            additional_cost: None,
            strive_cost: None,
            casting_restrictions: vec![],
            casting_options: vec![],
            layout_kind: None,
            parse_warnings: vec![OracleDiagnostic::IgnoredRemainder {
                text: "back diagnostic".to_string(),
                parser: "transform_test".to_string(),
                line_index: 0,
            }],
        });

        id
    }

    #[test]
    fn transform_flips_to_back_face() {
        let mut state = GameState::new_two_player(42);
        let id = setup_dfc(&mut state);
        let mut events = Vec::new();

        transform_permanent(&mut state, id, &mut events).unwrap();

        let obj = &state.objects[&id];
        assert!(obj.transformed);
        assert_eq!(obj.name, "Werewolf Back");
        assert_eq!(obj.power(Reader::Outside), Some(4));
        assert_eq!(obj.toughness(Reader::Outside), Some(4));
        assert_eq!(obj.keywords, vec![Keyword::Trample]);
        assert_eq!(
            crate::types::ability::effect_variant_name(&obj.abilities[0].effect),
            "BackAbility"
        );
        assert_eq!(obj.color, vec![ManaColor::Green, ManaColor::Red]);
        assert!(matches!(
            obj.parse_warnings.as_slice(),
            [OracleDiagnostic::IgnoredRemainder { text, .. }] if text == "back diagnostic"
        ));
        assert!(state.layers_dirty.is_dirty());
        assert_eq!(events.len(), 1);
        assert_eq!(events[0], GameEvent::Transformed { object_id: id });
    }

    #[test]
    fn transform_back_restores_front_face() {
        let mut state = GameState::new_two_player(42);
        let id = setup_dfc(&mut state);
        let mut events = Vec::new();

        transform_permanent(&mut state, id, &mut events).unwrap();
        transform_permanent(&mut state, id, &mut events).unwrap();

        let obj = &state.objects[&id];
        assert!(!obj.transformed);
        assert_eq!(obj.name, "Werewolf Front");
        assert!(matches!(
            obj.parse_warnings.as_slice(),
            [OracleDiagnostic::IgnoredRemainder { text, .. }] if text == "front diagnostic"
        ));
        assert_eq!(events.len(), 2);
    }

    /// CR 707.2 + CR 613.1 + CR 701.27a: the face a transform turns away is stored
    /// as its copiable values — its base fields — never its layer-modified live
    /// ones, so continuous effects apply over it again from its printed values
    /// when it returns. The nearest printed board is Grub, Storied Matriarch
    /// under Goblin Chieftain ("Other Goblin creatures you control get +1/+1 and
    /// have haste."); the real board is the `grub_storied_matriarch_769`
    /// integration row. This mirrors `flip::tests::
    /// flip_stashes_printed_characteristics_not_layer_modified_ones`.
    ///
    /// Case (ii): no printed card reaches a transform with an uninitialized
    /// base: every card object is installed by `apply_card_face_to_object`, and
    /// a token's first layer pass seeds its base before it can be transformed.
    /// The nearest printed shape is the Incubator token from Blighted
    /// Burgeoning ("When this Aura enters, incubate 2. (Create an Incubator
    /// token with two +1/+1 counters on it and "{2}: Transform this token." It
    /// transforms into a 0/0 Phyrexian artifact creature.)"). This mirrors
    /// `printed_cards::tests::swap_object_faces_stores_copiable_values_in_every_zone`
    /// case (ii) for the transform writer.
    ///
    /// Revert-failing: let the transform stash the live snapshot again
    /// (`snapshot_object_face`) and the stored front face is 3/4 with haste, so
    /// the restored front face is 3/4 with haste in both its live and base
    /// fields — every P/T and keyword assertion in (i) fails. Drop
    /// `swap_object_faces`'s `sync_missing_base_characteristics` call and (ii)
    /// stores no P/T and no card types.
    #[test]
    fn transform_stashes_copiable_values_not_layer_modified_ones() {
        let mut state = GameState::new_two_player(42);
        let id = setup_dfc(&mut state);
        {
            // Stand in for an active continuous effect (+1/+1 and a granted
            // keyword): live fields inflated, `base_*` untouched.
            let obj = state.objects.get_mut(&id).unwrap();
            obj.set_power(Some(3));
            obj.set_toughness(Some(4));
            obj.keywords.push(Keyword::Haste);
        }
        let mut events = Vec::new();

        transform_permanent(&mut state, id, &mut events).unwrap();
        let obj = &state.objects[&id];
        assert_eq!(obj.name, "Werewolf Back", "reach-guard: it transformed");
        let stored = obj.back_face.as_ref().expect("the front face is stored");
        assert_eq!(stored.name, "Werewolf Front");
        assert_eq!(
            (stored.power, stored.toughness),
            (Some(2), Some(3)),
            "CR 707.2: the stored face holds its printed 2/3, not the inflated 3/4"
        );
        assert_eq!(
            stored.keywords,
            vec![Keyword::Vigilance],
            "CR 707.2: a granted keyword is not a copiable value"
        );

        transform_permanent(&mut state, id, &mut events).unwrap();
        let obj = &state.objects[&id];
        assert_eq!(
            obj.name, "Werewolf Front",
            "reach-guard: it transformed back"
        );
        assert_eq!(
            (obj.power(Reader::Outside), obj.toughness(Reader::Outside)),
            (Some(2), Some(3))
        );
        assert_eq!(
            (
                obj.copiable_base_power(Reader::Outside),
                obj.copiable_base_toughness(Reader::Outside)
            ),
            (Some(2), Some(3))
        );
        assert_eq!(obj.keywords, vec![Keyword::Vigilance]);
        assert_eq!(obj.base_keywords, vec![Keyword::Vigilance]);

        // (ii) A fixture whose base no layer pass has seeded: live-only writes.
        let fixture = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Unseeded Front".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&fixture).unwrap();
            obj.card_types.core_types.push(CoreType::Artifact);
            obj.card_types.subtypes.push("Incubator".to_string());
            obj.set_power(Some(2));
            obj.set_toughness(Some(2));
            let mut back = crate::game::printed_cards::snapshot_object_face(obj);
            back.name = "Unseeded Back".to_string();
            obj.back_face = Some(back);
            assert!(
                !obj.base_characteristics_initialized
                    && obj.copiable_base_power(Reader::Outside).is_none()
                    && obj.base_card_types == CardType::default(),
                "reach-guard: the fixture's base is unseeded"
            );
        }

        transform_permanent(&mut state, fixture, &mut events).unwrap();
        let obj = &state.objects[&fixture];
        assert_eq!(obj.name, "Unseeded Back", "reach-guard: it transformed");
        let stored = obj.back_face.as_ref().expect("the front face is stored");
        assert_eq!(stored.name, "Unseeded Front");
        assert_eq!(
            (stored.power, stored.toughness),
            (Some(2), Some(2)),
            "CR 613.1: the stored face holds the unseeded face's P/T"
        );
        assert_eq!(stored.card_types.core_types, vec![CoreType::Artifact]);
        assert_eq!(stored.card_types.subtypes, vec!["Incubator".to_string()]);
    }

    /// G1: transforming a double-faced permanent issues a new timestamp on each
    /// flip in both directions (CR 613.7g). A non-DFC permanent (no back face)
    /// returns before the write and draws no timestamp. Reverting Step 4 leaves
    /// the timestamp unchanged across a transform, so the strict-increase
    /// asserts fail.
    #[test]
    fn transform_bumps_timestamp_each_flip_but_not_for_non_dfc() {
        let mut state = GameState::new_two_player(42);
        let id = setup_dfc(&mut state);
        let mut events = Vec::new();

        let ts_initial = state.objects[&id].timestamp;

        transform_permanent(&mut state, id, &mut events).unwrap();
        let ts_front_to_back = state.objects[&id].timestamp;
        assert!(
            ts_front_to_back > ts_initial,
            "transforming to the back face must issue a new timestamp (CR 613.7g)"
        );

        transform_permanent(&mut state, id, &mut events).unwrap();
        let ts_back_to_front = state.objects[&id].timestamp;
        assert!(
            ts_back_to_front > ts_front_to_back,
            "transforming back to the front face must issue a new timestamp (CR 613.7g)"
        );

        // A non-DFC permanent (no back face) errors before the write -> no draw.
        let plain = create_object(
            &mut state,
            CardId(9),
            PlayerId(0),
            "Bear".to_string(),
            Zone::Battlefield,
        );
        let plain_ts = state.objects[&plain].timestamp;
        assert!(transform_permanent(&mut state, plain, &mut events).is_err());
        assert_eq!(
            state.objects[&plain].timestamp, plain_ts,
            "a non-DFC permanent must not draw a timestamp on a failed transform"
        );
    }

    #[test]
    fn zone_change_resets_transformed() {
        let mut state = GameState::new_two_player(42);
        let id = setup_dfc(&mut state);
        let mut events = Vec::new();

        // Transform to back face
        transform_permanent(&mut state, id, &mut events).unwrap();
        assert!(state.objects[&id].transformed);
        assert_eq!(state.objects[&id].name, "Werewolf Back");

        // Move to graveyard (zone change should reset to front face)
        crate::game::zones::move_to_zone(&mut state, id, Zone::Graveyard, &mut events);

        let obj = &state.objects[&id];
        assert!(!obj.transformed);
        assert_eq!(obj.name, "Werewolf Front");
        assert_eq!(obj.power(Reader::Outside), Some(2));
        assert_eq!(obj.toughness(Reader::Outside), Some(3));
    }

    #[test]
    fn non_dfc_cannot_transform() {
        let mut state = GameState::new_two_player(42);
        let id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Regular Card".to_string(),
            Zone::Battlefield,
        );
        let mut events = Vec::new();

        let result = transform_permanent(&mut state, id, &mut events);
        assert!(result.is_err());
        assert!(events.is_empty());
    }

    /// CR 702.145b + CR 702.145e + CR 712.11a: ordinary instructions are restricted,
    /// while designation transforms and entry use their own paths.
    #[test]
    fn transform_cause_restricts_only_ordinary_transforms() {
        use crate::types::ability::{StaticDefinition, TargetFilter};
        use crate::types::statics::StaticMode;

        let mut state = GameState::new_two_player(42);
        let setup = |state: &mut GameState| {
            let id = setup_dfc(state);
            let obj = state.objects.get_mut(&id).unwrap();
            obj.keywords = vec![Keyword::Daybound];
            obj.base_keywords = vec![Keyword::Daybound];
            obj.back_face.as_mut().unwrap().keywords = vec![Keyword::Nightbound];
            id
        };
        let id = setup(&mut state);
        let timestamp = state.objects[&id].timestamp;
        let mut events = Vec::new();
        assert!(!can_transform(&state, id));
        transform_permanent(&mut state, id, &mut events).unwrap();
        assert!(events.is_empty());
        assert!(!state.objects[&id].transformed);
        assert_eq!(state.objects[&id].timestamp, timestamp);

        transform_permanent_with_cause(
            &mut state,
            id,
            TransformCause::DayNightDesignation,
            &mut events,
        )
        .unwrap();
        assert_eq!(events.len(), 1);
        assert!(matches!(events[0], GameEvent::Transformed { object_id } if object_id == id));
        assert!(state.objects[&id].transformed);
        assert!(state.objects[&id].has_keyword(&Keyword::Nightbound));
        events.clear();
        let timestamp = state.objects[&id].timestamp;
        assert!(!can_transform(&state, id));
        transform_permanent(&mut state, id, &mut events).unwrap();
        assert!(events.is_empty());
        assert!(state.objects[&id].transformed);
        assert_eq!(state.objects[&id].timestamp, timestamp);

        let blocked = setup(&mut state);
        state
            .objects
            .get_mut(&blocked)
            .unwrap()
            .static_definitions
            .push(
                StaticDefinition::new(StaticMode::Other("CantTransform".to_string()))
                    .affected(TargetFilter::SelfRef),
            );
        transform_permanent_with_cause(
            &mut state,
            blocked,
            TransformCause::DayNightDesignation,
            &mut events,
        )
        .unwrap();
        assert!(events.is_empty());
        assert!(!state.objects[&blocked].transformed);

        let entering = setup(&mut state);
        enter_back_face_up(&mut state, entering).unwrap();
        assert!(state.objects[&entering].transformed);
        assert!(events.is_empty());
    }

    #[test]
    fn cant_transform_suppresses_transform() {
        // CR 701.27: A permanent with "Can't transform" silently no-ops.
        use crate::types::ability::{StaticDefinition, TargetFilter};
        use crate::types::statics::StaticMode;

        let mut state = GameState::new_two_player(42);
        let id = setup_dfc(&mut state);
        state.objects.get_mut(&id).unwrap().static_definitions.push(
            StaticDefinition::new(StaticMode::Other("CantTransform".to_string()))
                .affected(TargetFilter::SelfRef),
        );
        let mut events = Vec::new();

        transform_permanent(&mut state, id, &mut events).unwrap();

        let obj = &state.objects[&id];
        assert!(!obj.transformed, "transform should have been blocked");
        assert_eq!(obj.name, "Werewolf Front");
        assert!(events.is_empty(), "no Transformed event should be emitted");
    }

    #[test]
    fn priority_omits_a_permanent_that_cannot_transform() {
        use crate::types::ability::{StaticDefinition, TargetFilter};
        use crate::types::game_state::WaitingFor;
        use crate::types::phase::Phase;
        use crate::types::statics::StaticMode;

        let mut state = GameState::new_two_player(42);
        state.phase = Phase::PreCombatMain;
        state.active_player = PlayerId(0);
        state.priority_player = PlayerId(0);
        state.waiting_for = WaitingFor::Priority {
            player: PlayerId(0),
        };
        let id = setup_dfc(&mut state);
        state.objects.get_mut(&id).unwrap().static_definitions.push(
            StaticDefinition::new(StaticMode::Other("CantTransform".to_string()))
                .affected(TargetFilter::SelfRef),
        );
        let principal = crate::game::engine::priority_principal_for_preflight(&state)
            .expect("the synchronized priority window has a principal");

        assert!(
            priority_transform_announcements(&state, &principal).is_empty(),
            "Priority must not announce a transform that the reducer silently ignores"
        );
    }

    /// CR 712.1 + CR 111.10i: `stored_double_face` answers "does `back_face` hold the other face
    /// of a double-faced card or token?", one row per gate. Each gated row starts from a plain
    /// object with a stored face and moves exactly one field, so only its gate can explain its
    /// verdict. Every row is checked and the mismatches are reported together.
    ///
    /// Nearest printed cards: (a)/(b) Kessig Prowler // Sinuous Predator; (c) Valentin, Dean of
    /// the Vein // Lisette, Dean of the Root; (d) Bruna, the Fading Light; (e) the Incubator token
    /// from Blighted Burgeoning's "incubate 2"; (f) Fire // Ice, Akki Lavarunner // Tok-Tok,
    /// Volcano Born, Bonecrusher Giant // Stomp, Dirgur Island Dragon // Skimming Strike and
    /// Adventurous Eater // Have a Bite; (h) a card manifested by Soul Summons; (i) Lae'zel,
    /// Githyanki Warrior after it specializes; (j) a token copy of Bottomless Pool // Locker Room
    /// under a Layer-1 copy of a creature; (k) Gemrazer mutated onto Kessig Prowler; (b2) Kessig
    /// Prowler after "{4}{G}: Transform this creature." twice; (n) Cackling Counterpart copying
    /// a Kessig Prowler that a copy effect made a copy of a Room. (g) is the stored face of
    /// Bonecrusher Giant // Stomp while Stomp is on the stack
    /// (`casting::swap_to_alternative_spell_face`). (m) is synthetic: production's
    /// `flip::stash_flip_face` stamps `Flip` (CR 710.4); the nearest printed board is a flipped
    /// Bushi Tenderfoot // Kenzo the Hardhearted.
    ///
    /// Revert-failing, one row per gate: drop the face-down gate ⇒ (h) is `Some`; the specialize
    /// gate ⇒ (i); the flipped gate ⇒ (m); the Room gate ⇒ (j); the Room gate's slot exception
    /// ⇒ (n); the merged gate ⇒ (k)'s Mutate and Augment rows; the `Single` gate ⇒ (g); replace
    /// `layout_is_single_faced_alternative` with `false` ⇒ every (f) row. (e) is the positive
    /// reach for the no-layout arm; (b) and (b2) show a transform keeps the stored layout.
    ///
    /// Every unmerged row also checks that [`is_double_faced_permanent`] agrees, since it
    /// delegates here; (k) keeps its merged reading and is excluded.
    #[test]
    fn stored_double_face_classifies_each_stored_face() {
        use crate::game::game_object::MergeKind;
        use crate::types::card::LayoutKind;

        let mut state = GameState::new_two_player(42);
        let with_face = |state: &mut GameState, name: &str, layout: Option<LayoutKind>| {
            let id = create_object(
                state,
                CardId(3),
                PlayerId(0),
                name.to_string(),
                Zone::Battlefield,
            );
            let obj = state.objects.get_mut(&id).unwrap();
            obj.card_types = CardType {
                supertypes: vec![],
                core_types: vec![CoreType::Creature],
                subtypes: vec![],
            };
            obj.base_card_types = obj.card_types.clone();
            obj.back_face = Some(BackFaceData {
                name: format!("{name} other face"),
                layout_kind: layout,
                ..Default::default()
            });
            id
        };
        let mut rows: Vec<(String, ObjectId, bool)> = Vec::new();

        // (a) a transforming double-faced card, front face up.
        let prowler = setup_dfc(&mut state);
        state
            .objects
            .get_mut(&prowler)
            .unwrap()
            .back_face
            .as_mut()
            .unwrap()
            .layout_kind = Some(LayoutKind::Transform);
        rows.push(("(a) Transform, front face up".into(), prowler, true));

        // (b) the same card after it transforms: its front face is stashed with its layout.
        let transformed = setup_dfc(&mut state);
        state
            .objects
            .get_mut(&transformed)
            .unwrap()
            .back_face
            .as_mut()
            .unwrap()
            .layout_kind = Some(LayoutKind::Transform);
        transform_permanent(&mut state, transformed, &mut Vec::new()).unwrap();
        assert_eq!(
            state.objects[&transformed]
                .back_face
                .as_ref()
                .map(|face| face.layout_kind),
            Some(Some(LayoutKind::Transform)),
            "(b) CR 701.27a: the transform stash keeps the face's layout"
        );
        rows.push((
            "(b) transformed, stash keeps its layout".into(),
            transformed,
            true,
        ));

        // (b2) the same card transformed twice: front face up again, `transformed` false.
        let round_trip = setup_dfc(&mut state);
        state
            .objects
            .get_mut(&round_trip)
            .unwrap()
            .back_face
            .as_mut()
            .unwrap()
            .layout_kind = Some(LayoutKind::Transform);
        transform_permanent(&mut state, round_trip, &mut Vec::new()).unwrap();
        transform_permanent(&mut state, round_trip, &mut Vec::new()).unwrap();
        assert!(
            !state.objects[&round_trip].transformed,
            "(b2) reach-guard: two transforms leave the front face up"
        );
        rows.push(("(b2) transformed twice".into(), round_trip, true));

        // (c) a modal double-faced card; (d) a meld card that has not melded.
        let modal = with_face(&mut state, "Valentin", Some(LayoutKind::Modal));
        rows.push(("(c) Modal".into(), modal, true));
        let meld_card = with_face(&mut state, "Bruna", Some(LayoutKind::Meld));
        rows.push(("(d) Meld face, not merged".into(), meld_card, true));

        // (e) an Incubator token from the production incubate resolver.
        let earlier: Vec<ObjectId> = state.battlefield.iter().copied().collect();
        crate::game::effects::incubate::resolve(
            &mut state,
            &crate::types::ability::ResolvedAbility::new(
                crate::types::ability::Effect::Incubate {
                    count: crate::types::ability::QuantityExpr::Fixed { value: 2 },
                },
                vec![],
                ObjectId(99),
                PlayerId(0),
            ),
            &mut Vec::new(),
        )
        .unwrap();
        crate::game::layers::mark_layers_full(&mut state);
        crate::game::layers::flush_layers(&mut state);
        let incubator = *state
            .battlefield
            .iter()
            .find(|id| !earlier.contains(id))
            .expect("incubate created an Incubator token");
        assert_eq!(
            state.objects[&incubator]
                .back_face
                .as_ref()
                .map(|face| (face.name.as_str(), face.layout_kind)),
            Some(("Phyrexian Token", None)),
            "(e) reach-guard: the payload stores the Phyrexian face with no layout"
        );
        rows.push(("(e) Incubator token".into(), incubator, true));

        // (f) single-faced cards that keep alternative characteristics in `back_face`.
        for layout in [
            LayoutKind::Split,
            LayoutKind::Flip,
            LayoutKind::Adventure,
            LayoutKind::Omen,
            LayoutKind::Prepare,
        ] {
            let id = with_face(&mut state, "Alternative", Some(layout));
            rows.push((format!("(f) {layout:?}"), id, false));
        }

        // (g) a stored `Single` layout.
        let single = with_face(&mut state, "Single", Some(LayoutKind::Single));
        rows.push(("(g) Single".into(), single, false));

        // (h) face down: `back_face` is the face-down stash.
        let face_down = with_face(&mut state, "Manifested", None);
        state.objects.get_mut(&face_down).unwrap().face_down = true;
        rows.push(("(h) face down".into(), face_down, false));

        // (i) specialized: `back_face` is the face before specializing.
        let specialized = with_face(&mut state, "Lae'zel", None);
        state
            .objects
            .get_mut(&specialized)
            .unwrap()
            .specialized_color = Some(ManaColor::Red);
        rows.push(("(i) specialized".into(), specialized, false));

        // (m) flipped: `back_face` is the flip stash (synthetic: no layout on the stash).
        let flipped = with_face(&mut state, "Kenzo the Hardhearted", None);
        state.objects.get_mut(&flipped).unwrap().flipped = true;
        rows.push(("(m) flipped, stash with no layout".into(), flipped, false));

        // (n) a double-faced copy token of a Room copy: printed Room type line, its other face
        // in `back_face`, and the Room half beside it.
        let room_faces = with_face(&mut state, "Bottomless Pool", Some(LayoutKind::Transform));
        {
            let obj = state.objects.get_mut(&room_faces).unwrap();
            obj.is_token = true;
            obj.base_card_types = CardType {
                supertypes: vec![],
                core_types: vec![CoreType::Enchantment],
                subtypes: vec!["Room".to_string()],
            };
            obj.double_faced_token_alternative = Some(BackFaceData {
                name: "Locker Room".to_string(),
                ..Default::default()
            });
        }
        rows.push((
            "(n) double-faced Room copy token, half beside the face".into(),
            room_faces,
            true,
        ));

        // (j) a Room-copy token: printed Room, stored half with no layout, and a live type
        // line without Room, as under a Layer-1 copy of a creature.
        let room_copy = with_face(&mut state, "Bottomless Pool", None);
        {
            let obj = state.objects.get_mut(&room_copy).unwrap();
            obj.is_token = true;
            obj.base_card_types = CardType {
                supertypes: vec![],
                core_types: vec![CoreType::Enchantment],
                subtypes: vec!["Room".to_string()],
            };
            assert!(
                !obj.card_types.subtypes.iter().any(|s| s == "Room"),
                "(j) reach-guard: the live type line has no Room"
            );
        }
        rows.push((
            "(j) Room copy, live type line not a Room".into(),
            room_copy,
            false,
        ));

        // (k) merged permanents over a transforming face.
        for (kind, expected) in [
            (MergeKind::Mutate, false),
            (MergeKind::Augment, false),
            (MergeKind::Meld, true),
        ] {
            let id = with_face(&mut state, "Merged", Some(LayoutKind::Transform));
            state.objects.get_mut(&id).unwrap().merge_kind = Some(kind);
            rows.push((format!("(k) merged by {kind:?}"), id, expected));
        }
        // (k2) a Mutate pile with the survivor on top storing a face with no layout, as an
        // Incubator token under Gemrazer does: still not a double-faced permanent (CR 731.2i),
        // though `is_double_faced_permanent`'s merged arm reads it as containing one.
        let pile = with_face(&mut state, "Incubator", None);
        {
            let obj = state.objects.get_mut(&pile).unwrap();
            obj.merge_kind = Some(MergeKind::Mutate);
            obj.merged_components = vec![pile, ObjectId(9_999)];
        }
        assert!(
            is_double_faced_permanent(&state.objects[&pile]),
            "(k2) CR 731.2j: the pile contains a double-faced component"
        );
        rows.push((
            "(k2) Mutate pile, Incubator face on top".into(),
            pile,
            false,
        ));

        // (l) no stored face.
        let plain = create_object(
            &mut state,
            CardId(4),
            PlayerId(0),
            "Plain".to_string(),
            Zone::Battlefield,
        );
        rows.push(("(l) no back_face".into(), plain, false));

        let mismatches: Vec<String> = rows
            .iter()
            .filter_map(|(row, id, expected)| {
                let found = stored_double_face(&state.objects[id]);
                (found.is_some() != *expected).then(|| {
                    format!(
                        "{row}: expected {}, got {:?}",
                        if *expected { "Some" } else { "None" },
                        found.map(|face| &face.name)
                    )
                })
            })
            .collect();
        assert!(
            mismatches.is_empty(),
            "stored_double_face misclassified: {mismatches:#?}"
        );

        // CR 712.13: `is_double_faced_permanent` delegates to `stored_double_face` for every
        // unmerged permanent. (k) keeps its merged reading and is excluded.
        let disagreements: Vec<&str> = rows
            .iter()
            .filter(|(_, id, _)| state.objects[id].merge_kind.is_none())
            .filter(|(_, id, _)| {
                let obj = &state.objects[id];
                is_double_faced_permanent(obj) != stored_double_face(obj).is_some()
            })
            .map(|(row, _, _)| row.as_str())
            .collect();
        assert!(
            disagreements.is_empty(),
            "is_double_faced_permanent disagrees with stored_double_face: {disagreements:#?}"
        );
    }

    /// CR 701.27a + CR 701.27d: `can_transform` agrees with the identity authority
    /// (`is_double_faced_permanent`): only a permanent represented by a double-faced token or a
    /// double-faced card has an other face to turn to. CR 712.12a: a face-down double-faced
    /// permanent can't transform. CR 731.2i: a merged permanent containing a double-faced
    /// component can. CR 701.27e: an instant or sorcery face is never a transform destination.
    /// Every row is checked and the mismatches are reported together.
    ///
    /// Printed shapes: (a) Kessig Prowler // Sinuous Predator; (j) a token copy of Mirror
    /// Room // Fractured Realm made by Cackling Counterpart; (n) Cackling Counterpart copying a
    /// Kessig Prowler that Mirrorweave made a copy of the Room; (h) a card manifested by Soul
    /// Summons; (k) Gemrazer mutated onto Kessig Prowler; (o) Startled Awake // Persistent
    /// Nightmare on the battlefield as Persistent Nightmare, whose other face, the sorcery
    /// Startled Awake, is never a transform destination (CR 701.27e); (p) Gemrazer mutated
    /// under Converter Beast's Incubator token animated by Karn's Touch; (q) the
    /// `owner_printing_projection` pile of a face-up creature mutated over a face-down morph.
    ///
    /// Revert-failing: the layout-only check admitted (j) and (h). A merged arm that reads
    /// the stored layout alone refuses (p) and (q2); (q) and (r) show it still refuses
    /// a face-down component; (o) shows the CR 701.27e
    /// conjunct is kept.
    #[test]
    fn can_transform_requires_a_physical_other_face() {
        use crate::game::game_object::MergeKind;
        use crate::types::card::LayoutKind;

        let mut state = GameState::new_two_player(42);
        let with_face = |state: &mut GameState, name: &str, layout: Option<LayoutKind>| {
            let id = create_object(
                state,
                CardId(3),
                PlayerId(0),
                name.to_string(),
                Zone::Battlefield,
            );
            let obj = state.objects.get_mut(&id).unwrap();
            obj.card_types = CardType {
                supertypes: vec![],
                core_types: vec![CoreType::Creature],
                subtypes: vec![],
            };
            obj.base_card_types = obj.card_types.clone();
            obj.back_face = Some(BackFaceData {
                name: format!("{name} other face"),
                layout_kind: layout,
                card_types: CardType {
                    supertypes: vec![],
                    core_types: vec![CoreType::Creature],
                    subtypes: vec![],
                },
                ..Default::default()
            });
            id
        };
        let room_type_line = || CardType {
            supertypes: vec![],
            core_types: vec![CoreType::Enchantment],
            subtypes: vec!["Room".to_string()],
        };
        let mut rows: Vec<(&str, ObjectId, bool)> = Vec::new();

        // (a) a transforming double-faced card, front face up.
        let prowler = setup_dfc(&mut state);
        state
            .objects
            .get_mut(&prowler)
            .unwrap()
            .back_face
            .as_mut()
            .unwrap()
            .layout_kind = Some(LayoutKind::Transform);
        rows.push(("(a) Transform, front face up", prowler, true));

        // (j) a single-faced Room-copy token: printed Room, its other half stored with no layout.
        let room_copy = with_face(&mut state, "Mirror Room", None);
        {
            let obj = state.objects.get_mut(&room_copy).unwrap();
            obj.is_token = true;
            obj.base_card_types = room_type_line();
        }
        rows.push(("(j) Room copy token, layout-less half", room_copy, false));

        // (n) a double-faced Room copy token: its other face stored, the Room half beside it.
        let room_faces = with_face(&mut state, "Kessig Prowler", Some(LayoutKind::Transform));
        {
            let obj = state.objects.get_mut(&room_faces).unwrap();
            obj.is_token = true;
            obj.base_card_types = room_type_line();
            obj.double_faced_token_alternative = Some(BackFaceData {
                name: "Fractured Realm".to_string(),
                ..Default::default()
            });
        }
        rows.push(("(n) double-faced Room copy token", room_faces, true));

        // (h) a face-down double-faced permanent: `back_face` is its face-down stash.
        let face_down = with_face(&mut state, "Manifested", Some(LayoutKind::Transform));
        state.objects.get_mut(&face_down).unwrap().face_down = true;
        rows.push(("(h) face-down double-faced permanent", face_down, false));

        // (k) a Mutate pile over a transforming face.
        let mutated = with_face(&mut state, "Gemrazer", Some(LayoutKind::Transform));
        state.objects.get_mut(&mutated).unwrap().merge_kind = Some(MergeKind::Mutate);
        rows.push(("(k) merged by Mutate over a Transform face", mutated, true));

        // (p) a Mutate pile whose topmost component is the survivor, which stores a face with
        // no layout, as a front-face-up Incubator token does (CR 111.10i). (q) the same face
        // on a survivor under another component, as a face-down stash under a face-up top is.
        // (r) the survivor on top, face down: its stored face is its face-down stash.
        let pile = |state: &mut GameState, name: &str, survivor_on_top: bool| {
            let survivor = with_face(state, name, None);
            let other = with_face(state, "Gemrazer", None);
            let obj = state.objects.get_mut(&survivor).unwrap();
            obj.merge_kind = Some(MergeKind::Mutate);
            obj.merged_components = if survivor_on_top {
                vec![survivor, other]
            } else {
                vec![other, survivor]
            };
            survivor
        };
        let incubator_on_top = pile(&mut state, "Incubator", true);
        rows.push((
            "(p) Mutate pile, Incubator face on top",
            incubator_on_top,
            true,
        ));
        let stash_under = pile(&mut state, "Morph", false);
        state
            .objects
            .get_mut(&stash_under)
            .unwrap()
            .component_face_down = Some(true);
        rows.push((
            "(q) Mutate pile, layout-less face under",
            stash_under,
            false,
        ));
        let incubator_under = pile(&mut state, "Incubator", false);
        rows.push((
            "(q2) Mutate pile, Incubator face under",
            incubator_under,
            true,
        ));
        let face_down_top = pile(&mut state, "Morph", true);
        state.objects.get_mut(&face_down_top).unwrap().face_down = true;
        rows.push((
            "(r) Mutate pile, face-down survivor on top",
            face_down_top,
            false,
        ));

        // CR 701.27a + CR 701.27d: copying characteristics does not
        // supply a physical reverse to a single-faced permanent.
        let values =
            crate::game::printed_cards::intrinsic_copiable_values(&state.objects[&prowler]);
        for token in [false, true] {
            let copy = with_face(&mut state, "Copy", Some(LayoutKind::Transform));
            let object = state.objects.get_mut(&copy).unwrap();
            object.is_token = token;
            if !token {
                object.back_face = None;
            }
            crate::game::printed_cards::apply_copiable_values(
                object,
                &values,
                crate::types::ability::CopyEffectInstanceRef {
                    continuous_effect_id: 1,
                    modification_index: 0,
                },
            );
            assert_eq!(object.name, values.name);
            rows.push(("copied face", copy, token));
        }

        let flip = with_face(&mut state, "Flip", Some(LayoutKind::Flip));
        rows.push(("flip alternative", flip, false));
        let meld = with_face(&mut state, "Meld", Some(LayoutKind::Meld));
        state.objects.get_mut(&meld).unwrap().merge_kind = Some(MergeKind::Meld);
        rows.push(("melded permanent", meld, false));
        let instant = with_face(&mut state, "Instant", Some(LayoutKind::Transform));
        state
            .objects
            .get_mut(&instant)
            .unwrap()
            .back_face
            .as_mut()
            .unwrap()
            .card_types
            .core_types = vec![CoreType::Instant];
        rows.push(("instant destination", instant, false));

        // (o) a Transform-layout stored face that is a sorcery.
        let sorcery_face = with_face(&mut state, "Sorcery Face", Some(LayoutKind::Transform));
        state
            .objects
            .get_mut(&sorcery_face)
            .unwrap()
            .back_face
            .as_mut()
            .unwrap()
            .card_types
            .core_types = vec![CoreType::Sorcery];
        rows.push(("(o) Transform face that is a sorcery", sorcery_face, false));

        let mismatches: Vec<String> = rows
            .iter()
            .filter_map(|(row, id, expected)| {
                let found = can_transform(&state, *id);
                (found != *expected).then(|| format!("{row}: expected {expected}, got {found}"))
            })
            .collect();
        assert!(
            mismatches.is_empty(),
            "can_transform misclassified: {mismatches:#?}"
        );
    }

    /// CR 701.27h: `is_transformed_permanent` across every `(transformed, modal_back_face)`
    /// pair, a split card's right half and both merge kinds. The constructed objects stand in
    /// for printed cards: `(false, true)` with a modal stash is Valentin, Dean of the Vein cast
    /// as Lisette, Dean of the Root; `(true, true)` is that Lisette after Moonmist ("Transform
    /// all Humans."); the split stash is Mirror Room cast as Fractured Realm.
    #[test]
    fn transformed_permanent_reads_the_face_that_is_up() {
        use crate::game::game_object::MergeKind;
        use crate::types::card::LayoutKind;

        let mut state = GameState::new_two_player(42);
        let mut row =
            |transformed: bool, modal_back_face: bool, edit: &dyn Fn(&mut GameObject)| -> bool {
                let id = setup_dfc(&mut state);
                let obj = state.objects.get_mut(&id).unwrap();
                obj.transformed = transformed;
                obj.modal_back_face = modal_back_face;
                edit(obj);
                is_transformed_permanent(&state.objects[&id])
            };
        let modal_stash = |obj: &mut GameObject| {
            obj.back_face.as_mut().unwrap().layout_kind = Some(LayoutKind::Modal);
        };

        // CR 701.27h: a front-face-up permanent that never transformed.
        assert!(
            !row(false, false, &|_| {}),
            "(false, false) is front face up"
        );
        // CR 701.27h + CR 712.6d: a transformed nonmodal double-faced permanent.
        assert!(row(true, false, &|_| {}), "(true, false) is back face up");
        // CR 701.27h + CR 712.8b: a modal double-faced card cast back face up.
        assert!(
            row(false, true, &modal_stash),
            "a modal back face up counts"
        );
        // CR 701.27h: "A permanent with its front face up is never considered a transformed
        // permanent, even if it had its back face up previously."
        assert!(
            !row(true, true, &modal_stash),
            "both flags set is front face up"
        );
        // CR 709.2 + CR 709.3: a Room cast as its right half records `modal_back_face`, but a
        // split card is one single-faced card, never a double-faced permanent.
        assert!(
            !row(false, true, &|obj| {
                obj.back_face.as_mut().unwrap().layout_kind = Some(LayoutKind::Split);
                obj.base_card_types = CardType {
                    supertypes: vec![],
                    core_types: vec![CoreType::Enchantment],
                    subtypes: vec!["Room".to_string()],
                };
                obj.card_types = obj.base_card_types.clone();
            }),
            "a Room's right half is not a transformed permanent"
        );
        // CR 701.27h + CR 731.2i: a merged permanent is never one, whatever face is up.
        assert!(
            !row(true, false, &|obj| obj.merge_kind = Some(MergeKind::Mutate)),
            "a mutated pile is never a transformed permanent"
        );
        assert!(
            !row(true, false, &|obj| obj.merge_kind = Some(MergeKind::Meld)),
            "a melded permanent is never a transformed permanent"
        );
    }

    #[test]
    fn off_battlefield_object_cannot_transform() {
        let mut state = GameState::new_two_player(42);
        let id = setup_dfc(&mut state);
        state.objects.get_mut(&id).unwrap().zone = Zone::Graveyard;
        let mut events = Vec::new();

        let result = transform_permanent(&mut state, id, &mut events);

        assert!(result.is_err());
        assert!(events.is_empty());
        assert!(!state.objects[&id].transformed);
    }
}
