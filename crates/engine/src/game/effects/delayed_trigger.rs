use crate::game::game_object::ObjectIncarnationRefExt;
use crate::game::object_reads::Reader;
use crate::types::ability::{
    generic_effect_application_filter, AbilityDefinition, ControllerRef, DelayedTriggerCondition,
    DelayedTriggerKind, Effect, EffectError, EffectKind, ManaProduction, PtValue, QuantityExpr,
    QuantityRef, ResolvedAbility, TargetFilter, TargetRef, TypedFilter,
};
#[cfg(test)]
use crate::types::counter::CounterType;
use crate::types::events::GameEvent;
use crate::types::game_state::{
    BattlefieldDepartureSourceContext, DelayedTrigger, GameState, TriggerSourceContext,
};
use crate::types::identifiers::{ObjectId, ObjectIncarnationRef, TrackedSetId};
use crate::types::zones::Zone;

/// CR 603.7e + CR 400.7: The source context a delayed triggered ability created
/// by `ability` carries. Its source is the creating ability's source, so it is
/// that ability's own capture — the exact incarnation that triggered, whose
/// history and last known information answer source-relative questions
/// ("creatures it blocked this turn", CR 113.7a). Spell and activated-ability
/// sources carry no trigger provenance, so the storage object's incarnation is
/// captured here rather than later rebinding the stored `ObjectId` — except an
/// activated ability announced before a blink names its announced incarnation
/// (CR 603.7c), so the epoch guards compare against the creator, not a
/// successor that entered since.
///
/// When the source changed zones before the delayed ability is created, the
/// binding follows it only if the creating ability can find the new object it
/// became (`ResolvedAbility::finds_source_successor`, CR 400.7e/f/j): Gift of
/// Immortality's dies trigger finds the Aura the state-based action put into
/// the graveyard (CR 400.7f), so its end-step "return this card" binds that
/// card. Otherwise the moved source is a new object (CR 400.7) and the
/// delayed ability keeps the original capture: Defiant Vanguard destroyed in
/// response to its blocks trigger still names the Vanguard that blocked.
pub(crate) fn delayed_source_context(
    state: &GameState,
    ability: &ResolvedAbility,
    delayed_source_id: ObjectId,
) -> Option<TriggerSourceContext> {
    let mut source_context = ability.trigger_source.clone().or_else(|| {
        let source = state.objects.get(&ability.source_id)?;
        let mut context = crate::game::triggers::trigger_source_context_for_latch(state, source);
        // CR 603.7c: an activated ability's delayed child names the announced
        // source incarnation, not whatever the storage id holds now. A blink
        // between announcement and resolution leaves a successor that is a new
        // object (CR 400.7); the epoch guards compare against this capture.
        if let Some(announced) = ability.announced_source_incarnation {
            context.identity.reference.incarnation = announced;
        }
        Some(context)
    })?;
    // The successor verdict is about `ability.source_id`, so it may only move a
    // capture of that same object: a forwarded `CreateBoon` child can carry a
    // rebound `source_id` while its delayed source stays the trigger source.
    if source_context.identity.reference.object_id == delayed_source_id
        && delayed_source_id == ability.source_id
        && ability.finds_source_successor(state)
    {
        if let Some(obj) = state.objects.get(&delayed_source_id) {
            source_context.identity.expected_zone = obj.zone;
            source_context.identity.reference.incarnation = obj.incarnation;
        }
    }
    Some(source_context)
}

/// CR 608.2c + CR 603.7c: Does this delayed payload's HEAD name the tracked set
/// the creating resolution published?
///
/// The plural anaphor is emitted as a `TrackedSet`/`TrackedSetFiltered` head
/// target (Golden Argosy's "Return them"), so that population is the referent
/// even when it is empty. Checking only the head is deliberate: a nested
/// continuation leg can carry a tracked-set reference while the head still
/// inherits its single referent — Fortune, Loyal Steed's "exile it …, then
/// return those cards" — and such payloads keep the latest-nonempty preference
/// in [`resolve`]. `ParentTarget` and `Any` heads are the inherited-referent
/// shapes and keep it too.
fn payload_names_tracked_set(effect: &Effect) -> bool {
    effect
        .target_filter()
        .is_some_and(super::filter_references_tracked_set)
}

fn declared_death_watch_slot(condition: &DelayedTriggerCondition) -> Option<usize> {
    use crate::types::ability::{TriggerDefinition, WheneverEventExpiry};
    use crate::types::triggers::TriggerMode;
    let DelayedTriggerCondition::WheneverEvent {
        trigger,
        expiry: WheneverEventExpiry::EndOfTurn,
    } = condition
    else {
        return None;
    };
    let Some(TargetFilter::ParentTargetSlot { index }) = trigger.valid_card else {
        return None;
    };
    let expected = TriggerDefinition::new(TriggerMode::ChangesZone)
        .origin(Zone::Battlefield)
        .destination(Zone::Graveyard)
        .valid_card(TargetFilter::ParentTargetSlot { index });
    (**trigger == expected).then_some(index)
}

/// Which parent reference a control-change watch's subject names, read from the
/// parser-emitted condition (before the binders erase it).
#[derive(Clone, Copy)]
enum ControlWatchSubject {
    /// A declared target slot (`ParentTargetSlot`: Stolen Uniform).
    Slot(usize),
    /// The bare `ParentTarget` anaphor, bound at install time to the chain's sole declared object target (Ogre Geargrabber).
    Parent,
}

/// CR 400.7 + CR 603.7c: the parent reference whose creation-time occurrence a
/// lose-control delayed watch is bound to, if any.
fn control_change_watch_subject(
    condition: &DelayedTriggerCondition,
) -> Option<ControlWatchSubject> {
    let trigger = match condition {
        DelayedTriggerCondition::WhenNextEvent {
            trigger,
            or_trigger: None,
            ..
        }
        | DelayedTriggerCondition::WheneverEvent { trigger, .. } => trigger,
        // An `or_trigger` is a second event shape the one stamp could not
        // describe; every other condition carries no trigger definition.
        DelayedTriggerCondition::WhenNextEvent {
            or_trigger: Some(_),
            ..
        }
        | DelayedTriggerCondition::AtNextPhase { .. }
        | DelayedTriggerCondition::AtNextPhaseForPlayer { .. }
        | DelayedTriggerCondition::AtBeginningOfAddedPhase { .. }
        | DelayedTriggerCondition::AtBeginningOfGrantedTurn { .. }
        | DelayedTriggerCondition::WhenLeavesPlay { .. }
        | DelayedTriggerCondition::WhenDies { .. }
        | DelayedTriggerCondition::WhenLeavesPlayFiltered { .. }
        | DelayedTriggerCondition::WhenEntersBattlefield { .. }
        | DelayedTriggerCondition::WhenDiesOrExiled { .. } => return None,
    };
    // CR 603.10d: only the lose side is a look-back trigger, judged on the
    // observation its event carries, which is the occurrence the stamp names.
    // The gain side matches without an observation and is not stamped.
    if !crate::game::triggers::is_look_back_control_change(&trigger.mode) {
        return None;
    }
    // Same let-else shape as `declared_death_watch_slot`: only the two parent
    // anaphors name a creation-time object; `SelfRef` and typed subjects are
    // judged by the matcher itself.
    if let Some(TargetFilter::ParentTargetSlot { index }) = trigger.valid_card {
        return Some(ControlWatchSubject::Slot(index));
    }
    (trigger.valid_card == Some(TargetFilter::ParentTarget)).then_some(ControlWatchSubject::Parent)
}

/// CR 608.2c + CR 115.1: "that <permanent>" in a chain that announced one
/// target names that target. The installing clause can sit below a
/// resolution-time instruction (Ogre Geargrabber's `Attach`) and inherit no
/// targets, so the referent is read from the chain root through the
/// declared-slot authority, with its announced pin and its CR 608.2b
/// legality stamp. A chain with a second declared slot names no single
/// object here, and a player slot is not a permanent: neither binds.
fn sole_declared_object_entry(
    state: &GameState,
    ability: &ResolvedAbility,
) -> Option<crate::game::ability_utils::DeclaredTargetEntry> {
    if crate::game::targeting::resolve_parent_slot_from_root(state, ability, 1).is_some() {
        return None;
    }
    crate::game::targeting::resolve_live_parent_slot_entry_from_root(state, ability, 0)
        .filter(|entry| matches!(entry.target, TargetRef::Object(_)))
}

fn bind_death_return_to_arrival(effect: &mut Effect) {
    // CR 400.7e + CR 603.7c: A direct return finds the object the death put
    // in the graveyard. Both spellings use the event-subject currency check.
    match effect {
        Effect::ChangeZone {
            origin,
            destination: Zone::Battlefield | Zone::Hand,
            target: target @ TargetFilter::ParentTarget,
            ..
        } => {
            *origin = Some(Zone::Graveyard);
            *target = TargetFilter::TriggeringSource;
        }
        Effect::Bounce {
            target: TargetFilter::ParentTarget,
            destination,
            selection: crate::types::ability::BounceSelection::Targeted,
        } => {
            *effect = Effect::ChangeZone {
                actor: Default::default(),
                origin: Some(Zone::Graveyard),
                destination: destination.unwrap_or(Zone::Hand),
                target: TargetFilter::TriggeringSource,
                owner_library: false,
                library_shuffle: Default::default(),
                enter_transformed: false,
                enters_under: None,
                enter_tapped: Default::default(),
                enters_attacking: false,
                up_to: false,
                enter_with_counters: Vec::new(),
                conditional_enter_with_counters: Vec::new(),
                face_down_profile: None,
                enters_modified_if: None,
            };
        }
        _ => {}
    }
}

/// CR 603.7: Create a delayed triggered ability during resolution.
pub fn resolve(
    state: &mut GameState,
    ability: &ResolvedAbility,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    let (mut condition, mut effect_def, uses_tracked_set) = match &ability.effect {
        Effect::CreateDelayedTrigger {
            condition,
            effect,
            uses_tracked_set,
        } => (
            condition.clone(),
            effect.as_ref().clone(),
            *uses_tracked_set,
        ),
        _ => {
            return Err(EffectError::MissingParam(
                "CreateDelayedTrigger".to_string(),
            ))
        }
    };

    // CR 603.7c + CR 400.7e: Decide the expected-zone question from the
    // PARSER-EMITTED condition, while its `ParentTarget` anaphor is still
    // visible.
    //
    // PLACEMENT IS LOAD-BEARING — DO NOT SINK THIS CALL. Three binders below
    // rewrite the exact filter shapes this predicate keys on:
    //   * `bind_tracked_set_to_condition`      — ParentTarget | Any | TrackedSet(0)
    //                                            -> TrackedSet { real_id }, including
    //                                            ParentTarget nested in And/Or/Not
    //   * `bind_parent_slots_from_root`          — ParentTargetSlot -> SpecificObject
    //                                            / SpecificPlayer (chain-root slot)
    //   * `bind_contextual_filter_to_condition` — ParentTarget -> SpecificObject
    //                                            / Or / Any
    // Evaluated after any of them, this predicate returns `false` for EVERY
    // in-class pair — both sides of its discrimination collapse to `false`, the
    // pin is always stamped, and Saffi Eriksdotter / Adarkar Valkyrie / Cryptek /
    // Together Forever / Whippoorwill / Fatal Fissure / Lagrella go permanently
    // inert. (Lagrella is the sharpest case: it is a tracked-set form, so its
    // condition is erased before the contextual bind runs at all.)
    //
    // NOTE the asymmetry with `ability_pins_object_anaphor` below, which
    // correctly stays inside the `ability_refs_parent_target` arm: that one
    // reads the EFFECT chain and is nested inside a post-bind read of the same
    // chain, so the two agree by construction. This one reads the CONDITION and
    // has no such nesting.
    //
    // The shipped `WheneverEvent` empty-parent early return below is the same
    // pattern and documents the same hazard: a decision that must be taken
    // before a binder erases its discriminator.
    let condition_expects_referent_move = condition_names_referent_zone_change(&condition);
    // CR 603.7a: the origin is the parsed condition and effect, before any binder rewrites them,
    // so each resolution of one creating ability makes the same delayed ability.
    let parsed_origin = (condition.clone(), (*effect_def.effect).clone());
    // CR 400.7 + CR 603.7c + CR 608.2c: a lose-control watch's subject, and the
    // declared-slot entry it names, read from the chain root.
    let control_watch = control_change_watch_subject(&condition).map(|subject| {
        let entry = match subject {
            ControlWatchSubject::Slot(index) => {
                crate::game::targeting::resolve_live_parent_slot_entry_from_root(
                    state, ability, index,
                )
            }
            ControlWatchSubject::Parent => sole_declared_object_entry(state, ability),
        };
        (subject, entry)
    });
    let delayed_watch_incarnation = if let Some(index) = declared_death_watch_slot(&condition) {
        // CR 400.7 + CR 603.7c: The ID-level read can succeed for an inherited
        // operand after a blink. Check this exact declaration's pin as well.
        let pin =
            crate::game::targeting::resolve_live_parent_slot_entry_from_root(state, ability, index)
                .and_then(|entry| match (entry.target, entry.pin) {
                    (TargetRef::Object(id), Some(pin))
                        if pin.object_id == id && pin.is_current(state) =>
                    {
                        Some(pin)
                    }
                    _ => None,
                });
        let Some(pin) = pin else {
            events.push(GameEvent::EffectResolved {
                kind: EffectKind::CreateDelayedTrigger,
                source_id: ability.source_id,
                subject: None,
            });
            return Ok(());
        };
        bind_death_return_to_arrival(&mut effect_def.effect);
        Some(pin)
    } else if matches!(&condition, DelayedTriggerCondition::WheneverEvent { trigger, .. }
        if trigger.mode == crate::types::triggers::TriggerMode::DamageDone
            && trigger.valid_source == Some(TargetFilter::ParentTarget))
    {
        // CR 603.7c + CR 400.7: "that creature" watches the chosen
        // incarnation even when the payload itself names only its source.
        ability
            .context
            .forwarded_result_context
            .as_deref()
            .and_then(|result| {
                match (
                    ability.targets.as_slice(),
                    result.object_incarnations.as_slice(),
                ) {
                    ([TargetRef::Object(id)], [pin]) if *id == pin.object_id => Some(*pin),
                    _ => None,
                }
            })
    } else if let Some((_, entry)) = &control_watch {
        // CR 400.7 + CR 603.7c: "that <permanent>" in a lose-control watch names
        // the object the creating instruction referred to, at its announced
        // occurrence; a later object with the same id is a new object.
        entry.as_ref().and_then(|entry| match entry.target {
            TargetRef::Object(id) => entry.pin.filter(|pin| pin.object_id == id).or_else(|| {
                state
                    .objects
                    .get(&id)
                    .map(ObjectIncarnationRef::from_object)
            }),
            TargetRef::Player(_) => None,
        })
    } else {
        None
    };

    // CR 603.7 + CR 608.2c: Resolve the most-recent tracked set once, up front,
    // so the tracked-set CONDITION rewrite runs BEFORE the single-target
    // contextual bind below. Genuine "those cards" tracked-set forms (Ugin the
    // Ineffable, Lagrella, Mechtitan Core — WhenLeavesPlayFiltered /
    // WhenEntersBattlefield) rewrite `ParentTarget` → `TrackedSet` first; the
    // contextual bind then sees `TrackedSet` and passes it through untouched.
    // Single-target "that creature" cards (Scarblade's Malice class) register no
    // tracked set, so `latest_tracked_set_id` is `None`, the tracked-set rewrite
    // is skipped, and the contextual bind rewrites `ParentTarget` → the concrete
    // chosen object. This ordering is mandatory: running the contextual bind
    // first would pre-empt the tracked-set rewrite and break the "those cards"
    // cards.
    // CR 603.7: Prefer the active nonempty resolution-chain set, then the latest
    // nonempty published set. An empty chain id (stale pre-choice publish) must
    // not shadow a later nonempty set (Storm Herald delayed exile).
    // CR 608.2c + CR 603.7c: a payload that NAMES the published set (a plural
    // anaphor such as Golden Argosy's "Return them", emitted by the parser as a
    // `TrackedSet` reference) binds the creating resolution's OWN publication,
    // empty included. An empty publication is a real referent — a population
    // with no members — so falling back to an older nonempty set would move
    // unrelated objects once the delayed trigger resolves. The nonempty
    // preference above stays for payloads that merely inherit a referent
    // (`ParentTarget`) instead of naming the set.
    let tracked_set_id = if uses_tracked_set {
        if let Some(id) = effect_def
            .effect
            .zone_move_tracked_set_id()
            .filter(|id| id.0 != 0)
        {
            // CR 706.3b + CR 603.7c: a captured result-table operand keeps
            // the creating resolution's population through replacement choices.
            Some(id)
        } else if condition.returns_exiled_event_subject(&effect_def.effect) {
            // CR 400.7j + CR 609.3: only this exile's arrival can return. A
            // present empty set binds normally. Without a publication there
            // is no move to perform when the timer fires.
            if state.chain_tracked_set_id.is_none() {
                *effect_def.effect = Effect::NoOp;
            }
            state.chain_tracked_set_id
        } else if matches!(
            &*effect_def.effect,
            Effect::ChangeZone {
                target: TargetFilter::SelfRef,
                ..
            }
        ) {
            // CR 400.7j: a payload naming the source finds only what this ability's own move moved, so it binds that publication as is, empty included.
            state.chain_tracked_set_id
        } else if payload_names_tracked_set(&effect_def.effect) {
            // CR 608.2c: the set is named, so a chain publication IS the
            // referent — empty included. With no chain publication at all
            // (a manually built ability, or a publisher that ran in an earlier
            // resolution) keep the established latest-nonempty fallback.
            state
                .chain_tracked_set_id
                .or_else(|| crate::game::targeting::latest_tracked_set_id(state))
        } else {
            state
                .chain_tracked_set_id
                .filter(|id| {
                    state
                        .tracked_object_sets
                        .get(id)
                        .is_some_and(|objects| !objects.is_empty())
                })
                .or_else(|| crate::game::targeting::latest_tracked_set_id(state))
        }
    } else {
        None
    };
    if let Some(real_id) = tracked_set_id {
        bind_tracked_set_to_condition(&mut condition, real_id);
    }

    // CR 608.2c + CR 603.7c + CR 601.2c: An anaphoric plural-set reference
    // ("those creatures" / "any of those creatures", parsed to a pre-bind
    // `ParentTarget`) back-references the parent ability's chosen/declared object
    // set. When that set is empty — a legal outcome for an "up to N target"
    // parent that chose zero (Kang Dynasty taps no creatures, CR 601.2c) — the
    // reference can match nothing, so the delayed trigger can never fire and must
    // NOT be installed. Skipping here is required: letting a bare `ParentTarget`
    // fall through to `bind_contextual_filter_to_condition`, whose empty-parent
    // rewrite resolves `ParentTarget` → `TargetFilter::Any`
    // (`parent_targets_filter(&[])`), would OVER-FIRE on every creature's combat
    // damage. The contextual bind rewrites all four `WheneverEvent` filter slots
    // (`valid_card`, `valid_source`, `valid_target`, `valid_subject_player`),
    // so a bare `ParentTarget` in ANY of them is over-fire prone and must gate
    // installation — not just `valid_source`. Scoped to a pre-bind `ParentTarget` only, so a `SelfRef`
    // reference (Human Torch's "he", whose empty `ability.targets` is normal) still
    // installs. "Bare" means the reference, not its position: the bind recurses
    // into `And` / `Or` / `Not`, and a `ParentTarget` it reaches there is
    // rewritten to `Any` just like a top-level one, so the guard refuses those
    // too — `reaches_bare_parent_target_bind` mirrors the binder's recursion
    // shape, and its doc names the shapes deliberately NOT gated (review of PR
    // #8749; the guard originally tested the top level only).
    //
    // CR 603.7c (issue #8721): `WhenNextEvent` refers to a particular object and
    // is bound by the SAME `bind_contextual_filter_to_condition` call below,
    // where it degrades identically —
    // so it is gated here too. It is listed second because it also carries an
    // `or_trigger`, whose filters go through the same rewrite.
    //
    // CR 608.2c + CR 608.2b (issue #8758): a `TargetFilter::ParentTargetSlot {
    // index }` in a condition filter names a slot of the WHOLE declared chain,
    // not of `ability.targets` — the clause that installs the trigger inherits
    // only its immediate parent's targets, so Stolen Uniform's installing
    // clause (three instructions below the two `TargetOnly` declarations)
    // holds one target, and slot 1 indexed into that list was out of range and
    // fell back to `Any`, a watch on every permanent its controller lost this
    // turn. The slot is resolved here through
    // `resolve_live_parent_slot_from_root`, the shared chain-root slot
    // authority, which also carries the CR 608.2b legality stamp and the
    // CR 400.7 pin. A slot it cannot resolve
    // — out of range, illegal as the spell resolved, or stale — names nothing
    // and becomes `TargetFilter::None`; the filter's own boolean structure then
    // decides what survives (an `Or` keeps its other branches, an `And`
    // collapses), and the install is refused only when NO alternative of the
    // condition can match any more (`condition_cannot_match`) — an illegal
    // referent must not take a still-legal alternative with it (CR 608.2b:
    // "Other parts of the effect for which those targets are not illegal may
    // still affect them"; review of PR #8881). A condition none of whose
    // alternatives can match installs no trigger, for the same reason the
    // empty-parent `ParentTarget` above installs none. It is bound BEFORE the
    // contextual bind so that bind never sees a slot; the four
    // `filter: TargetFilter` variants go through the same call, so the slot
    // rule covers every condition that carries a filter.
    let mut filter_groups = condition_filter_groups(&mut condition);
    for filter in filter_groups.iter_mut().flatten() {
        let _bound = bind_parent_slots_from_root(filter, &|index| {
            crate::game::targeting::resolve_live_parent_slot_from_root(state, ability, index)
        });
    }
    // CR 608.2b: an unavailable announcement cannot become an unrestricted
    // event condition. Check before contextual binding erases ParentTarget;
    // genuinely unassigned empty bindings keep their existing behavior.
    let references_unavailable_parent = ability.has_authoritative_empty_binding()
        && filter_groups
            .iter()
            .flatten()
            .any(|filter| reaches_bare_parent_target_bind(filter));
    let no_alternative_can_match = condition_cannot_match(&filter_groups);
    let over_fire_prone_triggers: Vec<&crate::types::ability::TriggerDefinition> = match &condition
    {
        DelayedTriggerCondition::WheneverEvent { trigger, .. } => vec![trigger.as_ref()],
        DelayedTriggerCondition::WhenNextEvent {
            trigger,
            or_trigger,
            ..
        } => std::iter::once(trigger.as_ref())
            .chain(or_trigger.as_deref())
            .collect(),
        // Enumerated rather than wildcarded (CLAUDE.md: "prefer exhaustive
        // `match` over fallback defaults"), so a future variant must make this
        // decision instead of inheriting a silent skip.
        //
        // These conditions carry no TriggerDefinition filter slots. Their
        // authoritative-empty references are guarded above through the shared
        // condition-filter enumeration; unassigned-empty behavior is unchanged.
        DelayedTriggerCondition::AtNextPhase { .. }
        | DelayedTriggerCondition::AtNextPhaseForPlayer { .. }
        | DelayedTriggerCondition::AtBeginningOfAddedPhase { .. }
        | DelayedTriggerCondition::AtBeginningOfGrantedTurn { .. }
        | DelayedTriggerCondition::WhenLeavesPlay { .. }
        | DelayedTriggerCondition::WhenDies { .. }
        | DelayedTriggerCondition::WhenLeavesPlayFiltered { .. }
        | DelayedTriggerCondition::WhenEntersBattlefield { .. }
        | DelayedTriggerCondition::WhenDiesOrExiled { .. } => Vec::new(),
    };
    // CR 608.2c: the referents a bare `ParentTarget` in the condition names. A
    // lose-control watch on the parent anaphor reads the chain's sole declared
    // object target (above); every other condition keeps the installing
    // clause's own targets, so the empty-parent refusal below (#8721) is
    // unchanged for them.
    let condition_parent_targets: Vec<TargetRef> = match &control_watch {
        Some((ControlWatchSubject::Parent, entry)) => {
            entry.iter().map(|entry| entry.target.clone()).collect()
        }
        Some((ControlWatchSubject::Slot(_), _)) | None => ability.targets.clone(),
    };
    let references_empty_parent = condition_parent_targets.is_empty()
        && over_fire_prone_triggers.iter().any(|trigger| {
            [
                &trigger.valid_source,
                &trigger.valid_card,
                &trigger.valid_target,
                &trigger.valid_subject_player,
            ]
            .iter()
            .any(|filter| filter.as_ref().is_some_and(reaches_bare_parent_target_bind))
        });
    if references_unavailable_parent || references_empty_parent || no_alternative_can_match {
        events.push(GameEvent::EffectResolved {
            kind: EffectKind::CreateDelayedTrigger,
            source_id: ability.source_id,
            subject: None,
        });
        return Ok(());
    }

    bind_contextual_filter_to_condition(&mut condition, &condition_parent_targets);
    bind_phase_watch_controller(
        &mut condition,
        ability.original_controller.unwrap_or(ability.controller),
    );

    // CR 603.7b: The next-turn window is fixed at creation. The parser emits the
    // symbolic `AfterCreationTurn` floor (compile-time AST has no runtime turn
    // number); stamp it to the actual creation turn here, mirroring the
    // `AtNextPhaseForPlayer` gate rewrite below.
    if let DelayedTriggerCondition::WheneverEvent {
        expiry: crate::types::ability::WheneverEventExpiry::UntilControllersNextTurn { after, .. },
        ..
    } = &mut condition
    {
        if matches!(after, crate::types::ability::TurnGate::AfterCreationTurn) {
            *after = crate::types::ability::TurnGate::After(state.turn_number);
        }
    }

    // CR 603.7a + CR 500.8: "that combat" names the phase the preceding
    // instruction of this resolution added (`last_added_phase_ids`). When none
    // was added (CR 500.10a; "this main phase" outside a main phase; a
    // first-of-turn phase that has already ended, CR 505.1b), no such phase
    // exists and no delayed trigger is created. The anaphor is singular and
    // every printed producer adds one phase, so several published phases are
    // not a reading of the text either, and also create nothing.
    if let DelayedTriggerCondition::AtBeginningOfAddedPhase { entry, .. } = &mut condition {
        let [added] = state.last_added_phase_ids.as_slice() else {
            events.push(GameEvent::EffectResolved {
                kind: EffectKind::CreateDelayedTrigger,
                source_id: ability.source_id,
                subject: None,
            });
            return Ok(());
        };
        *entry = Some(*added);
    }

    // CR 603.7a + CR 500.7: "that turn" names the extra turn the preceding
    // instruction of this resolution granted (`last_granted_extra_turn_ids`).
    // When none was granted (no recipient, a count of zero) no such turn exists
    // and no delayed trigger is created. The anaphor is singular, so several
    // granted turns are not a reading of the text either, and also create
    // nothing.
    if let DelayedTriggerCondition::AtBeginningOfGrantedTurn { turn, .. } = &mut condition {
        let [granted] = state.last_granted_extra_turn_ids.as_slice() else {
            events.push(GameEvent::EffectResolved {
                kind: EffectKind::CreateDelayedTrigger,
                source_id: ability.source_id,
                subject: None,
            });
            return Ok(());
        };
        *turn = Some(*granted);
    }

    // CR 608.2h + CR 603.7a: Freeze this instruction's replacement-settled
    // result when the delayed ability is created. The later upkeep may see an
    // entirely different battlefield, so the token body stores a fixed count.
    if let Some((result_id, spec)) = &ability.reads_return_result {
        let crate::types::ability::InstructionResultRead::ZoneChanges(spec) = spec else {
            return Err(EffectError::InvalidParam(
                "delayed effect requires a zone-change instruction reader".to_string(),
            ));
        };
        let occurrence = state
            .active_return_result_occurrence
            .ok_or_else(|| EffectError::MissingParam("return result occurrence".to_string()))?;
        let records = state
            .return_result_frames
            .get(&occurrence)
            .and_then(|frame| frame.get(result_id))
            .ok_or_else(|| EffectError::MissingParam("settled return result".to_string()))?;
        let records = records.zone_changes().ok_or_else(|| {
            EffectError::InvalidParam("expected a zone-change instruction result".to_string())
        })?;
        if spec.recipient != crate::types::ability::ControllerRef::You {
            return Err(EffectError::InvalidParam(
                "unsupported return recipient".to_string(),
            ));
        }
        let ctx = crate::game::filter::FilterContext::from_ability(ability);
        let count = records
            .iter()
            .filter(|record| {
                record.to_zone == spec.destination
                    && record.arrival.owner == ability.controller
                    && crate::game::filter::matches_target_filter_on_zone_change_record(
                        state, record, &spec.noun, &ctx,
                    )
            })
            .count();
        let count = i32::try_from(count)
            .map_err(|_| EffectError::InvalidParam("return result count overflow".to_string()))?;
        let Effect::Token {
            count: token_count, ..
        } = effect_def.effect.as_mut()
        else {
            return Err(EffectError::InvalidParam(
                "return reader has no token body".to_string(),
            ));
        };
        *token_count = QuantityExpr::Fixed { value: count };
    }

    // CR 603.7c: Build the delayed trigger's resolved ability from the full
    // definition, preserving sub_ability chains. A bare `effect_def.effect`
    // clone dropped continuation clauses — e.g. Dalkovan Encampment's
    // "create … Warrior tokens … sacrifice them at the beginning of the next
    // end step" inner chain (Token → CreateDelayedTrigger{Sacrifice}) never
    // reached runtime when registered inside a WheneverEvent delayed trigger.
    // CR 603.7c + CR 608.2c: A forward-result continuation can temporarily
    // rebind `source_id` so an immediate SelfRef rider addresses the moved
    // object. A delayed trigger remains owned by the trigger source, which the
    // captured trigger provenance preserves across that local rebind.
    let delayed_source_id = ability
        .context
        .forwarded_result_context
        .as_ref()
        .and(ability.trigger_source.as_ref())
        .map(|source| source.identity.reference.object_id)
        .unwrap_or(ability.source_id);
    // CR 608.2h: propagate the creating ability's chain-root target list so a
    // counter-gated "that many" nested in the delayed payload still reads the
    // live/LKI chain-root target once the trigger fires, instead of an empty
    // list (see `build_resolved_from_def_with_chain_root`'s doc).
    let mut delayed_ability = crate::game::ability_utils::build_resolved_from_def_with_chain_root(
        &effect_def,
        delayed_source_id,
        ability.controller,
        ability.context.chain_root_targets.clone(),
    );

    // CR 603.7: Bind the most recent tracked set to the built ability chain's
    // effect target filter, resolving sentinel TrackedSetId(0) or
    // TargetFilter::Any, and upgrading ChangeZone → ChangeZoneAll for delayed
    // triggers (which have empty explicit targets). Reuses `tracked_set_id`
    // resolved above; the condition rewrite ran there so it precedes the
    // single-target contextual bind. This operates on the built `delayed_ability`
    // (not the condition), so it must stay after the ability chain is built.
    if let Some(real_id) = tracked_set_id {
        // CR 608.2c + CR 603.7c: which referent a payload's `ParentTarget`
        // names is decided by the PARSER, not inferred here. A plural anaphor
        // to a published set is emitted as the `TrackedSet` sentinel (Golden
        // Argosy's "Return them"); a singular creation-source reference stays
        // `ParentTarget` (Fortune, Loyal Steed's "exile it") and must keep the
        // parent/event-source binding below rather than absorb the whole set.
        // Neither the absence of a declared target slot nor the fall back to
        // `latest_tracked_set_id` proves a plural referent, so no rewrite is
        // applied here.
        bind_tracked_set_to_ability_chain(&mut delayed_ability, real_id);
    }

    // CR 603.7c: A delayed trigger whose inner effect names an object from its
    // CREATION event — via either event-subject anaphor (`TriggeringSource`,
    // `EventTarget`; see `EVENT_SUBJECT_ANAPHORS`) or via ParentTarget — must
    // snapshot that object at creation time. At creation, current_trigger_event =
    // ZoneChanged { dying_creature } and TriggeringSource resolves correctly;
    // for an "at end of combat" destroy it is DamageDealt { target } and
    // EventTarget resolves correctly.
    //
    // Without the snapshot, at end-step / end-of-combat firing:
    //   current_trigger_event = PhaseChanged { End }
    //   - is_pure_event_context_filter(TriggeringSource) = true → block IS entered
    //   - resolve_event_context_target returns None (PhaseChanged carries no
    //     ZoneChanged source object)
    //   - execution falls through to chosen_targets_satisfy_filter check
    //   - chosen_targets_satisfy_filter(TriggeringSource) = false
    //     (matches_target_filter always returns false for TriggeringSource)
    //   - second resolve_event_context_target attempt → None
    //   - final ability.targets.clone() fallback returns [] (empty snapshot)
    //     → the zone move silently skips (bugs #2883 Grave Betrayal,
    //       #2886 Liliana emblem), and the delayed destroy silently skips
    //       (#4229 Ohran Viper, Lowland/Thicket/Simic Basilisk).
    //
    // With the snapshot: delayed_ability.targets = [dying_creature] at
    // creation, and the final fallback correctly returns [dying_creature].
    //
    // CR 603.7c: See separate branch for LastCreated snapshots.
    //
    // Event-delayed triggers, including one-shot `WhenNextEvent`, must not
    // snapshot an event-subject anaphor at creation: each firing resolves it
    // from the event that actually fired the trigger. Only phase-delayed
    // triggers need the creation-time fallback because their later phase event
    // has no object subject.
    //
    // CR 603.7b: Computed ONCE here and reused for the creation-snapshot gate, the
    // `DelayedTrigger.one_shot` field. `condition`'s variant is not reassigned
    // between them.
    let one_shot = !matches!(
        condition,
        crate::types::ability::DelayedTriggerCondition::WheneverEvent { .. }
    );
    // CR 400.7 + CR 603.7c: Pin each snapshotted ParentTarget referent to the
    // incarnation it has right now. CR 400.7j lets the later parts of this same
    // effect find an object this effect just moved to a public zone (Goryo's
    // Vengeance reanimates, then refers to the creature it returned), so the
    // epoch captured here is the post-move one. If that object later changes
    // zones, with or without returning, it becomes a new object and this pin
    // stops matching.
    //
    // TWO gates, both mandatory:
    //  * `ability_pins_object_anaphor` — only genuine ParentTarget/ParentTargetSlot
    //    OBJECT anaphors. Controller/Owner derive players and are built to
    //    survive departure under CR 608.2h. Correct to evaluate HERE, inside
    //    this arm, because the enclosing `ability_refs_parent_target` is a
    //    post-bind read of the SAME chain (`bind_tracked_set_to_ability_chain`
    //    already ran), so the two agree by construction. Do NOT hoist it above
    //    that binder.
    //  * `!condition_expects_referent_move` — computed at the top of this
    //    function from the PARSER-EMITTED condition. A delayed trigger whose
    //    CONDITION is the referent's own zone change expects the referent to
    //    have moved (CR 603.7c operative test; CR 400.7e). Pinning it would make
    //    it inert forever. THIS VALUE MUST COME FROM THERE — recomputing it here
    //    reads a condition both binders have already rewritten and yields
    //    `false` for every card in the class.
    //
    // Scoped to the ParentTarget arm: the event-subject arm computes its own
    // pins inline against the same operative test (see below).
    let creation_time_provenance = condition.uses_creation_time_provenance();
    // CR 603.7a + CR 603.10a: the battlefield departure a phase-delayed ability was created under,
    // if any — single authority for the "that many" freeze partition and the lookback stamp below.
    let creation_departure_event: Option<GameEvent> = creation_time_provenance
        .then(|| state.current_trigger_event.clone())
        .flatten()
        .filter(|event| {
            matches!(
                event,
                GameEvent::ZoneChanged {
                    from: Some(Zone::Battlefield),
                    ..
                }
            )
        });
    // CR 608.2k: TWO different questions, deliberately asked separately.
    //
    // `chain_names_event_subject` — does ANY clause name an event subject? This
    // gates the per-node rebind pass, which must run whenever any clause needs
    // its own referent.
    //
    // `root_event_subject_anaphor` — does the ROOT clause name one, and which?
    // This drives the root `targets` snapshot, which binds the ROOT.
    //
    // Asking the chain-wide question for the ROOT snapshot is wrong: a root that
    // names no event subject (a `ParentTarget` return, a `TargetOnly` land
    // choice) would take the event-subject arm on the strength of a DESCENDANT's
    // anaphor, skip `parent_target_snapshot`, and bind the root slot to the
    // descendant's event referent. Before `bind_event_subject_nodes` existed
    // that over-broad root binding was load-bearing — it was the only way a
    // descendant's anaphor survived to firing. Now each clause carries its own
    // binding, so the root is free to answer only for itself.
    let chain_names_event_subject = creation_time_provenance
        && super::ability_event_subject_anaphor(&delayed_ability).is_some();
    let root_event_subject_anaphor = creation_time_provenance
        .then(|| super::effect_event_subject_anaphor(&delayed_ability.effect))
        .flatten();
    // CR 603.7c + CR 400.7e: the creation event's moved subject, when the
    // payload's parent referent comes from that event rather than the chain.
    let creation_subject = creation_event_subject(state, ability);
    let (snapshot_targets, target_pins, illegal) = if let Some(anaphor) = root_event_subject_anaphor
    {
        // CR 608.2k: An event-subject anaphor always reads the event context —
        // `TriggeringSource` the event's subject (the dying creature of a
        // ZoneChanged), `EventTarget` its object slot (the damaged creature of
        // a DamageDealt) — never the parent ability's chosen targets. Bypasses
        // parent_target_snapshot's ability.targets early-return, which is
        // correct for ParentTarget (Flickerwisp) but wrong here.
        //
        // Resolving the ANAPHOR THE CLAUSE ACTUALLY NAMES, rather than a
        // hardcoded `TriggeringSource`, is what keeps the two members of the
        // set from drifting: CR 120.1 makes the subject the damage DEALER, so
        // snapshotting `TriggeringSource` for an `EventTarget` chain would
        // destroy the attacking creature instead of the one it damaged.
        let (targets, pins) =
            snapshot_event_subject(state, Some(ability), anaphor, ability.source_id);
        (targets, pins, Vec::new())
    } else if super::ability_refs_parent_target(&delayed_ability) {
        let mut targets = parent_target_snapshot(state, ability);
        // CR 608.2h + CR 603.7c: the referent gate finds nothing once the
        // creation event's subject has become a new object (CR 400.7), but the
        // payload may still read information from it ("its owner draws a
        // card"), which uses its last known information. Bind the subject;
        // what may act on it is decided by the pins below.
        let mut gate_rejected = None;
        if targets.is_empty() {
            if let Some(subject) = creation_subject.as_ref() {
                targets = crate::game::targeting::admit_inferred_source_referents(
                    state,
                    ability,
                    vec![TargetRef::Object(subject.id)],
                );
                gate_rejected = Some(subject);
            }
        }
        let pins_object_anaphor = super::ability_pins_object_anaphor(&delayed_ability)
            && !condition_expects_referent_move;
        // CR 603.7c + CR 400.7e: binding gate G. The creation-referent
        // binding below acts only for a phase-delayed payload (its firing
        // event names no object), inside this arm's own pin gate, without a
        // forwarded result (which keeps its own incarnations, CR 400.7j),
        // and only for a referent that came from the creation event. Outside
        // it the arm's output is unchanged.
        let bound_subject = creation_subject.as_ref().filter(|_| {
            creation_time_provenance
                && pins_object_anaphor
                && ability.context.forwarded_result_context.is_none()
        });
        // CR 731.3 + CR 731.3c + CR 609.3: a merged permanent's departure made
        // several objects, and "it" finds all of them. Bind each component
        // the departure split out now, while the departure is still the
        // current event, so a survivor that moves again cannot hide them.
        // Only a payload that carries several objects through a pause takes
        // them (`root_payload_resumes_multi_object_move`).
        if bound_subject.is_some_and(|subject| subject.from == Some(Zone::Battlefield))
            && root_payload_resumes_multi_object_move(&effect_def.effect)
        {
            if let Some(event) = state.current_trigger_event.as_ref() {
                for id in crate::game::merge::departure_event_components(state, event) {
                    if !targets.contains(&TargetRef::Object(id)) {
                        targets.push(TargetRef::Object(id));
                    }
                }
            }
        }
        let pins = if pins_object_anaphor {
            ability
                .context
                .forwarded_result_context
                .as_ref()
                .map(|context| context.object_incarnations.clone())
                .unwrap_or_else(|| {
                    targets
                        .iter()
                        .filter_map(|target| match target {
                            // CR 603.7c + CR 400.7e: a creation-event subject
                            // that is not the source is pinned to the object
                            // the event made, or to its departed incarnation
                            // once that object has moved again. The source is
                            // decided by `admit_inferred_source_referents`.
                            TargetRef::Object(id) => match bound_subject.or(gate_rejected) {
                                // CR 603.7c + CR 400.7: a subject the referent gate rejected
                                // is pinned to its departed incarnation whatever the
                                // condition, so no later firing affects the new object.
                                Some(subject) if subject.id == *id && *id != ability.source_id => {
                                    Some(subject.arrival)
                                }
                                _ => state.objects.get(id).map(
                                    crate::types::identifiers::ObjectIncarnationRef::from_object,
                                ),
                            },
                            TargetRef::Player(_) => None,
                        })
                        .collect()
                })
        } else {
            Vec::new()
        };
        let illegal = creation_illegal_referents(state, ability, &targets, &pins);
        (targets, pins, illegal)
    } else if effect_references_last_created(&delayed_ability.effect)
        && !state.last_created_token_ids.is_empty()
    {
        // CR 603.7c + CR 400.7: pin the snapshotted referents, gated on `condition_expects_referent_move` as the parent-target arm is. Unpinned, a delayed sacrifice whose referents are all gone falls past `pinned_object_targets_all_stale` into an untargeted sacrifice matched against the live `last_created_token_ids`.
        let pins = if condition_expects_referent_move {
            Vec::new()
        } else {
            state
                .last_created_token_ids
                .iter()
                .filter_map(|id| state.objects.get(id))
                .map(crate::types::identifiers::ObjectIncarnationRef::from_object)
                .collect()
        };
        (
            state
                .last_created_token_ids
                .iter()
                .map(|&id| TargetRef::Object(id))
                .collect(),
            pins,
            Vec::new(),
        )
    } else {
        (vec![], Vec::new(), Vec::new())
    };

    // CR 109.5 + CR 608.2c + CR 603.7a: "your next <phase>" binds the trigger
    // to the ability's controller; "that player's next <phase>" binds it to a
    // chained effect's target's OWNER (CR 400.3) instead — The Eternal
    // Wanderer's +1 exiles up to one target ARTIFACT OR CREATURE that may
    // belong to any player, so the delayed return must fire on ITS owner's
    // next end step, not unconditionally on the ability's controller's. The
    // parser emits a placeholder `PlayerId(0)` in `AtNextPhaseForPlayer.player`
    // because compile-time AST has no access to runtime player ids; `binding`
    // says which live player to rewrite it to. Mirrors the
    // `bind_contextual_filter_to_condition` pattern above. Stamped after the
    // referent snapshot, so the owner binding can read the referent the payload
    // actually binds.
    //
    // CR 603.7a + CR 608.2c: `chosen_player_stamp` carries the resolved
    // `ChosenPlayer` id past this block so it can be stamped onto the built
    // `delayed_ability.targets` below (`delayed_ability` is built fresh via
    // `build_resolved_from_def`, so `chosen_players` does NOT survive
    // creation→fire but `targets` does).
    let mut chosen_player_stamp: Option<crate::types::player::PlayerId> = None;
    if let DelayedTriggerCondition::AtNextPhaseForPlayer {
        player,
        gate,
        binding,
        ..
    } = &mut condition
    {
        *player = match binding {
            crate::types::ability::DelayedTriggerPlayerBinding::Controller => ability.controller,
            // CR 608.2c + CR 400.3: resolve "that player" from the first
            // object among the parent effect's chosen targets — the exiled
            // permanent's owner, invariant across the zone change that just
            // moved it (CR 400.3 only relocates library/graveyard/hand
            // destinations to the owner's own zone; it does not change who
            // the owner IS). Falls back to the ability's controller if the
            // parent target is somehow gone (e.g. a malformed chain with no
            // object target) rather than leaving a stale sentinel PlayerId.
            crate::types::ability::DelayedTriggerPlayerBinding::ParentTargetOwner => {
                first_object_owner(state, &ability.targets)
                    // CR 108.3: an untargeted moved object's owner is read from the creation tracked set.
                    .or_else(|| {
                        tracked_set_id
                            .and_then(|id| state.tracked_object_sets.get(&id))
                            .and_then(|objects| objects.first())
                            .and_then(|id| state.objects.get(id))
                            .map(|obj| obj.owner)
                    })
                    // CR 603.7e + CR 108.3: "their" after "under its owner's control"
                    // (Phytotitan) names the owner of the object this payload returns,
                    // not the trigger's controller (CR 603.3a): the payload's creation
                    // referent, else the creation event's recorded subject when no
                    // successor of it could be found.
                    .or_else(|| first_object_owner(state, &snapshot_targets))
                    .or_else(|| creation_subject.as_ref().map(|subject| subject.owner))
                    .unwrap_or(ability.controller)
            }
            // CR 603.7a + CR 608.2c: resolve "that player" from the Nth
            // `Effect::Choose { Opponent }` answer recorded in the resolving
            // ability's `chosen_players` (Faramir's "choose an opponent …
            // at the beginning of that player's next end step"). FAIL-CLOSED:
            // a missing index (malformed chain, no choice made) errors —
            // never a controller fallback, which would fire the delayed
            // body on the wrong player's turn.
            crate::types::ability::DelayedTriggerPlayerBinding::ChosenPlayer { index } => {
                match ability.chosen_players.get(*index as usize) {
                    Some(chosen) => {
                        chosen_player_stamp = Some(*chosen);
                        *chosen
                    }
                    // A missing index is a malformed chain (binding references a
                    // choice that was never made): surface it as an error in
                    // every build rather than silently dropping the trigger
                    // in release while passing debug tests.
                    None => {
                        return Err(crate::types::ability::EffectError::InvalidParam(
                            format!(
                                "ChosenPlayer binding index {index} has no chosen player; cannot create delayed trigger"
                            ),
                        ));
                    }
                }
            }
        };
        // CR 513.2 + CR 603.7a: the "on your next turn" floor only becomes
        // concrete at creation. Stamp the symbolic parse-time gate to the actual
        // creation turn so the matcher skips the current turn's matching phase.
        if matches!(gate, crate::types::ability::TurnGate::AfterCreationTurn) {
            *gate = crate::types::ability::TurnGate::After(state.turn_number);
        }
    }

    // CR 603.7c: Stamp `ChangeZone.origin` from the CREATION event's
    // TriggeringSource destination zone only for phase-delayed triggers, whose
    // later firing event has no source and relies on the creation-time snapshot.
    // Event-delayed triggers re-resolve TriggeringSource from their firing event.
    //
    // Deliberately NARROWER than the snapshot above, which covers both
    // `EVENT_SUBJECT_ANAPHORS`: `triggering_source_destination_zone` reads the
    // destination of the event's own moved object (`ZoneChanged.to` /
    // `Milled.to`). That is the zone the SUBJECT landed in, which says nothing
    // about where an `EventTarget` referent is — on a `DamageDealt` event there
    // is no destination at all. Stamping it onto an `EventTarget` chain would
    // invent a zone guard the creation event never established.
    if creation_time_provenance && super::ability_refs_triggering_source(&delayed_ability) {
        if let Some(zone) = triggering_source_destination_zone(state) {
            stamp_triggering_source_origins_in_ability_chain(&mut delayed_ability, zone);
        }
    }

    // CR 603.7 + CR 608.2h: Snapshot parent-resolution-dependent
    // quantity refs to Fixed before the delayed trigger gets stashed.
    // After this call, the delayed ability chain holds no parent context refs.
    //
    // CR 603.7a + CR 608.2c + CR 608.2h: a phase-delayed ability fires on a phase event that
    // carries no amount, when `last_effect_count` no longer holds the creating resolution's
    // count (it is reset as each stack object begins resolving, in `stack::resolve_top`, and
    // per player action in engine.rs). Because of that reset, a creator resolving from the stack
    // reads here only a count its own resolution stamped, or none; a CR 615.5 rider reads the
    // amount its own replacement application stamped. When the CREATING resolution's
    // EventContextAmount cascade determined an amount
    // (`quantity::determined_event_context_amount` is `Some`, zero included) — a preceding
    // instruction's count (Synthetic Destiny's exiled creatures) or the creating trigger's event
    // amount — the payload's FIRST instruction's "that many"/"that much" names it, so it is
    // frozen now. An amount the creating resolution did not determine stays live (pre-existing
    // behavior; Sacred Boon's 'damage prevented this way' currently has no resolution-time source
    // and needs its own referent). The freeze reaches only the effect variants
    // `snapshot_parent_dependent_quantities` walks. Event-delayed triggers read their firing
    // event and stay live (None); departure-created phase-delayed triggers stay live: a
    // counter-placing 'that many' answers from the creation lookback event (CR 603.10a); other
    // forms are not yet supported.
    let first_instruction_amount = if creation_time_provenance && creation_departure_event.is_none()
    {
        crate::game::quantity::determined_event_context_amount(state, ability)
    } else {
        None
    };
    if uses_tracked_set && ability.reads_return_result.is_none() {
        // Only this first instruction can name the creating mill. Each attack
        // still supplies its own subject when the delayed ability fires.
        delayed_ability
            .effect
            .for_each_quantity_expr_mut(&mut |expr| {
                snapshot_quantity_leaves(expr, &|qty| {
                    let (filter, cause) = qty.mill_graveyard_count()?;
                    Some(crate::game::quantity::creating_mill_graveyard_count(
                        state, ability, filter, cause,
                    ))
                });
            });
    }
    snapshot_parent_dependent_quantities_in_ability_chain(
        &mut delayed_ability,
        state,
        ability,
        first_instruction_amount,
    );

    // CR 603.7c: freeze a `LastCreated` reference to the tokens just snapshotted
    // into `targets`, so a per-win loop that overwrites `last_created_token_ids`
    // (Mirror March #5966) does not make every per-win delayed exile re-resolve
    // to only the final win's token at end-step. Must run while the effect still
    // reads `LastCreated` and before `targets` is consumed downstream.
    if state.last_created_token_ids.is_empty()
        && matches!(
            &delayed_ability.effect,
            Effect::ChangeZone {
                target: TargetFilter::LastCreated,
                ..
            } | Effect::ChangeZoneAll {
                target: TargetFilter::LastCreated,
                ..
            } | Effect::Sacrifice {
                target: TargetFilter::LastCreated,
                ..
            }
        )
    {
        // CR 603.7c + CR 609.3: no object was created for this cleanup.
        // Keep the trigger and its continuation. Leaving a live LastCreated
        // operand here could move a token from a later resolution.
        delayed_ability.effect = Effect::NoOp;
    } else if !snapshot_targets.is_empty()
        && effect_references_last_created(&delayed_ability.effect)
    {
        rebind_last_created_to_parent_target(&mut delayed_ability.effect);
    } else if snapshot_targets.is_empty()
        && matches!(
            delayed_ability.effect.target_filter(),
            Some(TargetFilter::ParentTarget)
        )
        && untargeted_host_referent(state, ability).is_some_and(|referent| referent.is_empty())
    {
        // CR 400.7 + CR 609.3: "it" names the source's host, and no live host is provable
        // (Wings of Hubris, its creature blinked in response). Keep the trigger, but not its
        // instruction: firing with no referent would look the host up again by storage id and
        // could sacrifice the returned creature, a new object.
        delayed_ability.effect = Effect::NoOp;
    }

    // CR 603.7a + CR 608.2c: the payload fires as its own root, where the creating chain's
    // declared players no longer exist; carry them while that chain does.
    delayed_ability.context.outer_declared_players =
        crate::game::targeting::live_declared_players(state, ability);
    delayed_ability.context.creation_illegal_referents = illegal;
    // CR 400.7 + CR 603.7c: bind the original objects while the creating
    // resolution still knows their incarnations in the expected zone.
    let target_pins = tracked_set_id
        .and_then(|id| {
            match &mut delayed_ability.effect {
                Effect::Sacrifice {
                    target,
                    count: crate::types::ability::SacrificeSelection::EntireReferent,
                    ..
                } if matches!(
                    condition,
                    DelayedTriggerCondition::AtNextPhase { .. }
                        | DelayedTriggerCondition::AtNextPhaseForPlayer { .. }
                ) && matches!(&*target, TargetFilter::TrackedSet { id: bound } if *bound == id) =>
                {
                    // CR 603.7c + CR 400.7: capture membership as well as incarnation.
                    // A later publication can extend the same set in place.
                    let members = tracked_member_pins(state, id, Zone::Battlefield);
                    let filters = members
                        .iter()
                        .map(|pin| TargetFilter::SpecificObject { id: pin.object_id })
                        .collect();
                    *target = TargetFilter::TrackedSetFiltered {
                        id,
                        filter: Box::new(identity_filter(filters, TargetFilter::None)),
                        caused_by: None,
                    };
                    Some(members)
                }
                Effect::ChangeZoneAll {
                    origin: None | Some(Zone::Exile),
                    target: TargetFilter::TrackedSet { id: bound },
                    ..
                } if *bound == id && target_pins.is_empty() => {
                    Some(tracked_member_pins(state, id, Zone::Exile))
                }
                _ => None,
            }
        })
        .unwrap_or(target_pins);
    delayed_ability.set_target_incarnations_recursive(target_pins);
    delayed_ability.set_unpinned_targets(snapshot_targets);
    // CR 115.10a: the creation-time referents are not chosen targets; a
    // target the payload declares is chosen when it triggers (CR 603.3d).
    crate::game::ability_utils::clear_chosen_target_slots(&mut delayed_ability);
    // CR 608.2b + CR 603.7c: retain an unavailable creation-time announcement
    // on reference-only payloads so firing cannot invent a new antecedent.
    // Runs before the chosen-player stamp below: the inherit gate reads
    // `targets.is_empty()`, so the pushed carrier must not be visible yet.
    if ability.has_authoritative_empty_binding()
        && ability.context.forwarded_result_context.is_none()
    {
        super::inherit_missing_parent_referent(&mut delayed_ability, ability);
    }
    // CR 603.7a + CR 608.2c: carry the `ChosenPlayer`-resolved id into the
    // fired body as its first player target, so `PlayerScope::Target` (and
    // `AbilityCondition::PlayerAttackedPlayer { attacker: Target, .. }`)
    // reads the chosen player at fire time. Scoped to the `ChosenPlayer`
    // binding only — `Controller`/`ParentTargetOwner` bodies keep their
    // existing target shapes untouched. Placed AFTER the unpinned reseed
    // above, which would otherwise clobber the stamp (the reseed covers
    // event/parent/last-created referents; the chosen-player carrier is
    // disjoint from all three).
    if let Some(chosen) = chosen_player_stamp {
        delayed_ability.push_target(TargetRef::Player(chosen));
    }
    // CR 608.2k: Give each clause that names an event-subject anaphor its own
    // referent, so a chain naming both the event's subject and its object slot
    // does not hand one clause the other's object.
    //
    // MUST run after `set_target_incarnations_recursive` (which stamps the
    // inherited-reference scope) and after the root `targets` assignment —
    // either would otherwise clobber the per-node bindings.
    //
    // Gated on the same creation-time-provenance test as the root snapshot:
    // event-delayed triggers re-resolve their anaphors from the event that
    // actually fires them and must not be frozen here.
    if chain_names_event_subject {
        bind_event_subject_nodes(
            &mut delayed_ability,
            state,
            ability.source_id,
            Some(ability),
        );
    }
    // CR 603.7c: A delayed triggered ability that refers to information from
    // its creation event keeps that creation-time binding for later resolution.
    delayed_ability.scoped_player = ability.scoped_player;
    // CR 603.7 + CR 603.10a + CR 608.2h: a phase-delayed ability created under
    // a battlefield departure ("When this creature dies, at the beginning of the
    // next end step, …") fires on a phase event that names no object. Carry the
    // departure itself so every object look-back read in the payload ("that
    // many", "its power", "this creature's counters") answers from the departed
    // object's last-known information. Event-delayed triggers are never stamped:
    // they read the event that actually fires them.
    if let Some(event) = &creation_departure_event {
        delayed_ability.set_creation_lookback_event_recursive(event);
    }
    let source_context = delayed_source_context(state, ability, delayed_ability.source_id);
    if let Some(mut source_context) = source_context {
        // CR 105.4 + CR 608.2c: "of that color" in the condition names THIS
        // resolution's color choice (Zombie Boa: "Choose a color. Whenever …
        // blocked by a creature of that color this turn"). The answer is read
        // from the resolution-scoped `named_color_this_resolution`, which a
        // later choice of another kind cannot overwrite, and captured into this
        // generator's own source snapshot here, at creation: each generator
        // keeps the color chosen for it, and a later activation's choice
        // cannot repaint an earlier generator.
        if let Some(color) = state.named_color_this_resolution {
            let reads_chosen_color = condition_filter_groups(&mut condition)
                .iter()
                .flatten()
                .any(|filter| {
                    crate::types::ability::filter_contains_filter_prop(filter, &|prop| {
                        matches!(
                            prop,
                            crate::types::ability::FilterProp::IsChosenColor {
                                chosen_by: crate::types::ability::ChosenColorBy::Source
                            }
                        )
                    })
                });
            if reads_chosen_color {
                source_context
                    .lki
                    .chosen_attributes
                    .push(crate::types::ability::ChosenAttribute::Color(color));
            }
        }
        delayed_ability.set_trigger_source_recursive(source_context);
        // CR 603.7d + CR 603.7e: the delayed ability is controlled by the player
        // who controlled its creator as it resolved. The source-context setter
        // stamps the source's controller, which is another player when the creator
        // is a copy of a triggered ability (CR 707.10: Return the Favor on
        // Ashling, the Limitless).
        delayed_ability.set_ability_controller_recursive(
            ability.original_controller.unwrap_or(ability.controller),
        );
    }
    // CR 109.5 + CR 701.21a: a phase-delayed "Sacrifice it" is told to "you", who can't
    // sacrifice a permanent another player controls (Arms Race). Name that actor beside the
    // pinned object, as the parser does for the printed form "its controller sacrifices it"
    // (Cauldron Dance). `You` is read as the ability resolves, so a copy instructs the player
    // who controls the copy (CR 707.10).
    if creation_time_provenance {
        if let Effect::Sacrifice {
            target: target @ (TargetFilter::ParentTarget | TargetFilter::ParentTargetSlot { .. }),
            ..
        } = &mut delayed_ability.effect
        {
            *target = TargetFilter::And {
                filters: vec![
                    target.clone(),
                    TargetFilter::Typed(TypedFilter::permanent().controller(ControllerRef::You)),
                ],
            };
        }
    }
    // CR 603.7e: the delayed ability has the same source, so the same card.
    let copied_face = crate::game::token_presets::token_face(state, ability).cloned();
    delayed_ability.set_copied_face_recursive(copied_face);

    // CR 701.27g: A delayed triggered ability may transform its source only if
    // that permanent has not transformed or converted since the delayed
    // ability was created. Capture the generation here, not when it fires.
    let source = state
        .objects
        .get(&ability.source_id)
        .filter(|object| object.back_face.is_some());
    let source_transformation_count = source.map(|object| object.transformation_count);
    delayed_ability.set_source_transformation_count_recursive(source_transformation_count);
    // CR 400.7: bind the delayed self-transform to the source's creation-time
    // incarnation; a later re-entry must not be restamped when the trigger fires.
    delayed_ability.set_source_incarnation_recursive(source.map(|object| object.incarnation));

    let (origin_condition, origin_effect) = parsed_origin;
    delayed_ability.delayed_origin = crate::game::triggers::delayed_ability_origin(
        state,
        ability.source_id,
        origin_condition,
        origin_effect,
    );

    // CR 603.7b: Most delayed triggers fire once and are removed.
    // WheneverEvent triggers fire each time and persist until end-of-turn cleanup.
    // `one_shot` was computed once above (single source of truth) and is reused here.
    delayed_ability.context.delayed_watch_incarnation = delayed_watch_incarnation;
    crate::game::triggers::install_delayed_trigger(
        state,
        DelayedTrigger {
            condition,
            ability: Box::new(delayed_ability),
            controller: ability.controller,
            source_id: delayed_source_id,
            one_shot,
            kind: DelayedTriggerKind::Ordinary,
            provenance: crate::types::identifiers::DelayedInstallIdentity::LegacyDelayed,
        },
        events,
    );

    events.push(GameEvent::EffectResolved {
        kind: EffectKind::CreateDelayedTrigger,
        source_id: ability.source_id,
        subject: None,
    });

    Ok(())
}

/// CR 400.7 + CR 603.7c: capture the bound members in their expected zone.
fn tracked_member_pins(
    state: &GameState,
    real_id: TrackedSetId,
    zone: Zone,
) -> Vec<ObjectIncarnationRef> {
    state
        .tracked_object_sets
        .get(&real_id)
        .into_iter()
        .flatten()
        .filter_map(|id| {
            if zone == Zone::Exile {
                if let Some(pin) = published_exile_arrival(state, real_id, *id) {
                    return Some(pin);
                }
            }
            state
                .objects
                .get(id)
                .filter(|object| object.zone == zone)
                .map(ObjectIncarnationRef::from_object)
        })
        .collect()
}

/// CR 400.7j + CR 603.7c: a later instruction can move the member again before
/// installation. Keep the object its producer exiled, even when that pin is stale.
fn published_exile_arrival(
    state: &GameState,
    set: TrackedSetId,
    member: ObjectId,
) -> Option<ObjectIncarnationRef> {
    if state.tracked_set_member_causes.get(&set)?.get(&member)?
        != &crate::types::ability::ThisWayCause::Exiled
    {
        return None;
    }
    let origin = state.tracked_set_member_origins.get(&set)?.get(&member)?;
    let departure = ObjectIncarnationRef::of(member, origin.departure_incarnation);
    let record = state.incarnation_departure_record(departure)?;
    // An exile action can be redirected. Check where this exact departure landed.
    if origin.departed_from? == Zone::Exile
        || record.from_zone != origin.departed_from
        || record.to_zone != Zone::Exile
    {
        return None;
    }
    record.recorded_zone_change_successor()
}

/// CR 108.3: the owner of the first object in `targets`.
fn first_object_owner(
    state: &GameState,
    targets: &[TargetRef],
) -> Option<crate::types::player::PlayerId> {
    targets.iter().find_map(|target| match target {
        TargetRef::Object(id) => state.objects.get(id).map(|obj| obj.owner),
        TargetRef::Player(_) => None,
    })
}

/// CR 603.7c + CR 400.7e: the object a delayed ability's creation event moved,
/// when the payload's parent referent comes from that event (the creating chain
/// names no referent, so `parent_target_snapshot` falls back to the event).
struct CreationEventSubject {
    id: ObjectId,
    /// CR 108.3: the moved object's owner, as recorded by the event.
    owner: crate::types::player::PlayerId,
    /// The incarnation the payload may still affect: the object the move
    /// created while it is still that object in the destination zone, else the
    /// departing incarnation the event recorded, which can never be current
    /// again (CR 400.7).
    arrival: crate::types::identifiers::ObjectIncarnationRef,
    /// The zone the creation event moved the subject from.
    from: Option<Zone>,
}

/// CR 603.7c + CR 400.7e: read the creation event's subject for
/// [`CreationEventSubject`]. `None` when the creating chain names its own
/// referent (chosen or chained objects keep their existing pins, CR 400.7j), or
/// when the creation event is not a zone change that records the departing
/// identity.
fn creation_event_subject(
    state: &GameState,
    ability: &ResolvedAbility,
) -> Option<CreationEventSubject> {
    if crate::game::targeting::parent_chain_referents(state, ability).is_some() {
        return None;
    }
    let event = state.current_trigger_event.as_ref()?;
    let GameEvent::ZoneChanged {
        object_id,
        from,
        to,
        record,
    } = event
    else {
        return None;
    };
    let departed = crate::game::targeting::event_context_incarnation(
        &TargetFilter::TriggeringSource,
        event,
        *object_id,
    )?;
    let arrival = state
        .objects
        .get(object_id)
        .filter(|object| {
            crate::types::ability::zone_change_record_has_live_successor(
                state,
                record,
                *to,
                object.zone,
                None,
            )
        })
        .map(crate::types::identifiers::ObjectIncarnationRef::from_object)
        .unwrap_or(departed);
    Some(CreationEventSubject {
        id: *object_id,
        owner: record.owner,
        arrival,
        from: *from,
    })
}

/// CR 731.3c + CR 609.3: whether the delayed payload's root operation can carry
/// several returned objects through a pause. Only `ChangeZone`'s targeted loop
/// stashes its unprocessed members in `PendingChangeZoneIteration.remaining` and
/// resumes them after a choice; `Bounce` is deliberately excluded because it
/// abandons its remaining targets on a pause (`bounce.rs`).
fn root_payload_resumes_multi_object_move(effect: &Effect) -> bool {
    matches!(
        effect,
        Effect::ChangeZone {
            target: TargetFilter::ParentTarget,
            ..
        }
    )
}

/// CR 603.7c + CR 608.2k + CR 400.7: Resolve one event-subject anaphor against
/// the CREATION event and pin the referent to its current incarnation.
///
/// The single authority for both the chain-wide root snapshot and the per-node
/// rebind below, so the two cannot drift in how they resolve or pin.
///
/// The pin implements CR 400.7 / CR 603.7c: "if that object leaves the
/// battlefield and returns, it becomes a new object and the ability no longer
/// affects it." Without it an "at end of combat" destroy would still hit a
/// creature that was damaged, then blinked or bounced, and came back before the
/// trigger fired. `live_object_targets` — the list `destroy::resolve` reads once
/// `targets` is non-empty — drops a stale pin.
///
/// Pinning is scoped to referents the creation event did NOT move, the same
/// operative test `condition_expects_referent_move` applies on the ParentTarget
/// arm. A `TriggeringSource` snapshot taken off a ZoneChanged/Milled event names
/// an object that event just moved, so it is ALREADY a new incarnation at
/// creation and a pin would make it inert forever (#2883 Grave Betrayal, #2886
/// Liliana emblem); its guard is the `ChangeZone.origin` stamp instead. A
/// `DamageDealt` event moves nothing, so its recipient is pinnable.
fn snapshot_event_subject(
    state: &GameState,
    creating: Option<&ResolvedAbility>,
    anaphor: &TargetFilter,
    source_id: crate::types::identifiers::ObjectId,
) -> (
    Vec<TargetRef>,
    Vec<crate::types::identifiers::ObjectIncarnationRef>,
) {
    // CR 400.7: the creating ability snapshots only a referent it can still find.
    let targets = match creating {
        Some(creating) => {
            crate::game::targeting::affected_event_context_target(state, creating, anaphor)
        }
        // allow-raw-event-referent: no creating ability (unit-test binder); identity is pinned below
        None => crate::game::targeting::resolve_event_context_target(state, anaphor, source_id),
    }
    .map(|t| vec![t])
    .unwrap_or_default();
    let creation_event_moved_this_referent = matches!(anaphor, TargetFilter::TriggeringSource)
        && triggering_source_destination_zone(state).is_some();
    let pins = if creation_event_moved_this_referent {
        Vec::new()
    } else {
        targets
            .iter()
            .filter_map(|target| match target {
                TargetRef::Object(id) => state
                    .objects
                    .get(id)
                    .map(crate::types::identifiers::ObjectIncarnationRef::from_object),
                TargetRef::Player(_) => None,
            })
            .collect()
    };
    (targets, pins)
}

/// CR 608.2k + CR 120.1 + CR 120.3: Bind each clause that names an
/// event-subject anaphor to ITS OWN referent.
///
/// `ResolvedAbility::targets` is a single shared slot, and the chain-wide root
/// snapshot fills it from the FIRST anaphor the chain names. A chain naming
/// both — the event's subject AND its object slot, e.g. "destroy that creature
/// and return it" — has two distinct referents (CR 120.1: the subject of an
/// active-voice damage condition is the DEALER; CR 120.3: its object slot is
/// the RECIPIENT), so that one shared slot would silently hand one clause the
/// other's object.
///
/// Every node that names an anaphor is bound from its own, unconditionally.
/// Keying off the node rather than off "differs from the chain-wide pick" is
/// what makes this correct in BOTH mixed orders: the chain-wide pick is
/// whichever anaphor comes first in [`EVENT_SUBJECT_ANAPHORS`], not whichever
/// the root clause happens to use, so a root naming `EventTarget` under a sub
/// naming `TriggeringSource` would otherwise keep the dealer.
///
/// This is safe precisely because propagation is gated on emptiness:
/// `effects::can_inherit_parent_targets` inherits a parent's targets only when
/// `sub.targets.is_empty()`, so a node given its own binding here keeps it.
///
/// Single-anaphor chains — the entire shipped corpus — are unaffected: a node
/// resolves to the same object it would have inherited. Nodes naming NO
/// event-subject anaphor (`ParentTarget`, typed pools) are left untouched,
/// because giving them targets would BLOCK the inheritance they rely on; so is
/// a node whose anaphor resolves to nothing, which falls back to inheritance
/// exactly as before.
fn bind_event_subject_nodes(
    ability: &mut ResolvedAbility,
    state: &GameState,
    source_id: crate::types::identifiers::ObjectId,
    creating: Option<&ResolvedAbility>,
) {
    if let Some(node_anaphor) = super::effect_event_subject_anaphor(&ability.effect) {
        let (targets, pins) = snapshot_event_subject(state, creating, node_anaphor, source_id);
        if !targets.is_empty() {
            concretize_mass_population_event_subject(&mut ability.effect, &targets);
            ability.set_unpinned_targets(targets);
            ability.target_incarnations = pins;
        }
    }
    for (_, child) in ability.child_links_mut() {
        bind_event_subject_nodes(child, state, source_id, creating);
    }
}

/// CR 603.7c + CR 608.2k: Concretize a MASS-POPULATION effect's event-subject
/// references to the object they name at creation time.
///
/// The mass family does not consume `ResolvedAbility::targets`. It scans a zone
/// and evaluates its `target` filter against each object, and
/// `matches_target_filter` resolves an event-subject anaphor from
/// `state.current_trigger_event` — which at the later phase event carries no
/// object. Populating `targets` alone therefore fixes the SINGLE-target effects
/// and leaves the mass ones silently affecting nothing.
///
/// Rewriting to `ParentTarget` is the technique
/// `rebind_last_created_to_parent_target` uses for `LastCreated`, and it is the
/// PIN-AWARE concrete form on this scan path: `filter::matches_target_filter`
/// resolves `ParentTarget` against `ability.targets` and additionally requires
/// `target_pin_is_current` (filter.rs), whereas `SpecificObject` is a bare
/// object-id comparison that never consults `target_incarnations`.
///
/// The NEGATIVE nested form is pin-correct too, but by a different route:
/// `filter::normalize_contextual_filter` concretizes `Not(ParentTarget)` into
/// `Not(SpecificObject)` before the scan, which would drop the pin — so
/// `effects::resolved_object_filter` pin-filters the referents it hands that
/// normalization, and an exclusion whose referent went stale collapses to
/// `Any` (nothing excluded) rather than continuing to spare a new object.
///
/// RECURSES through the enclosing filter structure rather than matching only a
/// bare leaf, mirroring `filter_refs_event_subject`'s traversal so detection and
/// concretization agree on what counts as a reference. A compound filter left
/// unconcretized is worse than a bare one: `Not(EventTarget)` whose inner
/// reference resolves to NOTHING at the phase event inverts into "everything",
/// turning a delayed "destroy each OTHER creature" into a board wipe that also
/// takes the referent it was meant to spare.
///
/// The enclosing structure is preserved exactly — only the leaves are replaced —
/// so `DistinctFrom { reference }` keeps its property shape and continues to be
/// read by its own resolver.
fn concretize_mass_population_event_subject(effect: &mut Effect, targets: &[TargetRef]) {
    if !targets
        .iter()
        .any(|target| matches!(target, TargetRef::Object(_)))
    {
        return;
    }
    let Some(target) = super::mass_population_target_mut(effect) else {
        return;
    };
    concretize_event_subject_leaves(target);
}

/// Replace every [`EVENT_SUBJECT_ANAPHORS`](super::EVENT_SUBJECT_ANAPHORS) leaf
/// with `ParentTarget`, preserving the enclosing filter structure.
///
/// `ParentTarget` — not `SpecificObject` — because it is the PIN-AWARE concrete
/// form on the scan-based mass paths. `filter::matches_target_filter` resolves
/// `ParentTarget` against `ability.targets` and additionally requires
/// `target_pin_is_current` (CR 400.7 + CR 603.7c: "match the creation-time
/// target only while its recorded incarnation is current"), whereas
/// `SpecificObject` is a bare object-id comparison that never consults
/// `target_incarnations`. Concretizing to `SpecificObject` would therefore
/// re-affect a referent that left and returned as a new object.
///
/// This is the same rewrite `rebind_last_created_to_parent_target` performs for
/// `LastCreated`, and for the same reason: `ParentTarget` reads the delayed
/// ability's own snapshotted `targets` and pins instead of live event state.
///
/// Traverses exactly the forms `effects::filter_refs_event_subject` inspects, so
/// a reference it can DETECT is a reference this can BIND. The two walking
/// different shapes is the bug class here: a detected-but-unbound reference
/// takes the creation snapshot path and then resolves against an empty event.
fn concretize_event_subject_leaves(filter: &mut TargetFilter) {
    match filter {
        TargetFilter::Typed(typed) => {
            for prop in &mut typed.properties {
                match prop {
                    crate::types::ability::FilterProp::DistinctFrom { reference } => {
                        concretize_event_subject_leaves(reference);
                    }
                    // CR 608.2k + CR 701.3a: the binder counterpart of
                    // `effects::filter_refs_event_subject`'s Host recursion — a
                    // mass payload whose host is the trigger event's subject or
                    // object slot must be rebound to `ParentTarget` too, or it is
                    // DETECTED (so it takes a creation snapshot) and left
                    // UNBOUND (so it resolves against the later phase event and
                    // affects nothing).
                    crate::types::ability::FilterProp::AttachedTo {
                        to: crate::types::ability::AttachmentReferent::Host { filter },
                    } => concretize_event_subject_leaves(filter),
                    _ => {}
                }
            }
        }
        TargetFilter::Or { filters } | TargetFilter::And { filters } => {
            for inner in filters {
                concretize_event_subject_leaves(inner);
            }
        }
        TargetFilter::Not { filter } => concretize_event_subject_leaves(filter),
        TargetFilter::TrackedSetFiltered { filter, .. } => concretize_event_subject_leaves(filter),
        other if super::EVENT_SUBJECT_ANAPHORS.contains(other) => {
            *other = TargetFilter::ParentTarget;
        }
        _ => {}
    }
}

/// CR 603.7c + CR 608.2c: the parent referent a DELAYED trigger snapshots at creation.
/// Tiers 1–4 are the shared chain authority (`targeting::parent_chain_referents`). Tier 5 is
/// the source's host, for an untargeted host instruction ([`untargeted_host_referent`]).
/// Tier 6 is the creation event's `TriggeringSource` (the fallback for slotless parents, where
/// "it" genuinely names the event source; #5901's Depthshaker Titan is why tier 4 must
/// short-circuit it). Tiers 5 and 6 are DELAYED-TRIGGER-SPECIFIC and deliberately live only here.
///
/// DO NOT hoist tiers 5 and 6 into `parent_chain_referents`, and DO NOT unify this function with
/// `effects::bind_detached_continuation_to_parent` — see that function's note.
///
/// CR 400.7 + CR 603.7e: the delayed ability's source is the creating ability's source, so an
/// own-source referent the creating ability can no longer find is not snapshotted.
fn parent_target_snapshot(state: &GameState, ability: &ResolvedAbility) -> Vec<TargetRef> {
    let referents = crate::game::targeting::parent_chain_referents(state, ability)
        .or_else(|| untargeted_host_referent(state, ability))
        .unwrap_or_else(|| {
            crate::game::targeting::affected_event_context_target(
                state,
                ability,
                &TargetFilter::ParentTarget,
            )
            .or_else(|| {
                crate::game::targeting::affected_event_context_target(
                    state,
                    ability,
                    &TargetFilter::TriggeringSource,
                )
            })
            .map(|target| vec![target])
            .unwrap_or_default()
        });
    crate::game::targeting::admit_inferred_source_referents(state, ability, referents)
}

/// CR 608.2c + CR 303.4b + CR 301.5a: the referent of "it" after a root instruction that affects
/// the source's host without targeting it: Wings of Hubris, "Equipped creature can't be blocked
/// this turn. Sacrifice it at the beginning of the next end step." `None` when the root is not
/// such an instruction; empty when it is but no host is provable, so "it" names nothing.
fn untargeted_host_referent(
    state: &GameState,
    ability: &ResolvedAbility,
) -> Option<Vec<TargetRef>> {
    let root = crate::game::targeting::resolving_root_ability(state, ability);
    let Effect::GenericEffect {
        static_abilities,
        target,
        ..
    } = &root.effect
    else {
        return None;
    };
    let ctx = crate::game::filter::FilterContext::from_ability(root);
    static_abilities
        .iter()
        .any(|static_def| {
            generic_effect_application_filter(target.as_ref(), static_def.affected.as_ref())
                .is_some_and(|affected| {
                    crate::game::filter::refers_to_source_host(state, affected, &ctx)
                })
        })
        .then(|| {
            crate::game::targeting::source_attachment_host(state, root)
                .map(|host| TargetRef::Object(host.object_id))
                .into_iter()
                .collect()
        })
}

/// CR 608.2b + CR 603.7c: latch unavailable creation referents without deleting
/// positional snapshot entries. One legal announcement of the same object keeps
/// that object's information available to this object-level history reader.
/// Each referent is recorded by the incarnation the snapshot pins for it (`pins`),
/// the same incarnation the reader compares, falling back to the live object.
fn creation_illegal_referents(
    state: &GameState,
    ability: &ResolvedAbility,
    snapshot: &[TargetRef],
    pins: &[crate::types::identifiers::ObjectIncarnationRef],
) -> Vec<crate::types::identifiers::ObjectIncarnationRef> {
    if !crate::game::targeting::resolves_on_stack(state, ability) {
        return Vec::new();
    }
    let root = crate::game::targeting::resolving_root_ability(state, ability);
    let declared = crate::game::ability_utils::declared_target_entries_in_chain(root);
    snapshot
        .iter()
        .filter_map(|target| {
            let TargetRef::Object(id) = target else {
                return None;
            };
            let mut slots = declared
                .iter()
                .enumerate()
                .filter(|(_, entry)| entry.target == *target)
                .map(|(slot, _)| slot)
                .peekable();
            if slots.peek().is_none()
                || !slots.all(|slot| {
                    root.illegal_target_slots.contains(&slot)
                        || root.unjudged_target_slots.contains(&slot)
                })
            {
                return None;
            }
            pins.iter()
                .find(|pin| pin.object_id == *id)
                .copied()
                .or_else(|| {
                    state
                        .objects
                        .get(id)
                        .map(crate::types::identifiers::ObjectIncarnationRef::from_object)
                })
        })
        .collect()
}

fn triggering_source_destination_zone(state: &GameState) -> Option<Zone> {
    match state.current_trigger_event.as_ref()? {
        GameEvent::ZoneChanged { to, .. } => Some(*to),
        // CR 701.17c: the milled card is in "the zone it moved to from the
        // library" — the destination this snapshot asks for.
        GameEvent::Milled { to, .. } => Some(*to),
        _ => None,
    }
}

/// CR 603.7c + CR 400.7: A delayed trigger that snapshots a zone-change event's
/// `TriggeringSource` may affect that object only if it remains in the event's
/// destination zone. Stamp unset `origin` guards so the zone-move resolver can
/// enforce that creation-event binding at delayed-trigger resolution.
fn stamp_triggering_source_origins_in_ability_chain(ability: &mut ResolvedAbility, expected: Zone) {
    stamp_triggering_source_origins(&mut ability.effect, expected);
    for (_, child) in ability.child_links_mut() {
        stamp_triggering_source_origins_in_ability_chain(child, expected);
    }
}

fn stamp_triggering_source_origins_in_definition_chain(
    ability: &mut AbilityDefinition,
    expected: Zone,
) {
    stamp_triggering_source_origins(&mut ability.effect, expected);
    if let Some(sub_ability) = ability.sub_ability.as_deref_mut() {
        stamp_triggering_source_origins_in_definition_chain(sub_ability, expected);
    }
    if let Some(else_ability) = ability.else_ability.as_deref_mut() {
        stamp_triggering_source_origins_in_definition_chain(else_ability, expected);
    }
}

/// CR 603.7c: Rebind a delayed effect's `TargetFilter::LastCreated` target to
/// `ParentTarget`, freezing it to the tokens snapshotted into the delayed
/// ability's `targets` at creation time (this is called only after those
/// `targets` are populated from `last_created_token_ids`). `LastCreated`
/// resolves live against `state.last_created_token_ids` when the trigger fires
/// (targeting.rs), which is wrong for a per-win loop (Mirror March #5966) that
/// overwrites that vector every win — at end-step every per-win delayed exile
/// would re-resolve to only the final win's token. `ParentTarget` instead reads
/// the delayed ability's own snapshotted `targets`, so each delayed exile binds
/// to the token created in its own iteration. Recurses into nested
/// `CreateDelayedTrigger` definition chains.
fn rebind_last_created_to_parent_target(effect: &mut Effect) {
    match effect {
        Effect::ChangeZone { target, .. } | Effect::ChangeZoneAll { target, .. }
            if matches!(target, TargetFilter::LastCreated) =>
        {
            *target = TargetFilter::ParentTarget;
        }
        Effect::CreateDelayedTrigger { effect, .. } => {
            rebind_last_created_to_parent_target_in_chain(effect);
        }
        _ => {}
    }
}

fn rebind_last_created_to_parent_target_in_chain(ability: &mut AbilityDefinition) {
    rebind_last_created_to_parent_target(&mut ability.effect);
    if let Some(sub_ability) = ability.sub_ability.as_deref_mut() {
        rebind_last_created_to_parent_target_in_chain(sub_ability);
    }
    if let Some(else_ability) = ability.else_ability.as_deref_mut() {
        rebind_last_created_to_parent_target_in_chain(else_ability);
    }
}

fn stamp_triggering_source_origins(effect: &mut Effect, expected: Zone) {
    match effect {
        Effect::ChangeZone { origin, target, .. }
        | Effect::ChangeZoneAll { origin, target, .. }
            if origin.is_none() && super::filter_refs_triggering_source(target) =>
        {
            *origin = Some(expected);
        }
        Effect::CreateDelayedTrigger { effect, .. } => {
            stamp_triggering_source_origins_in_definition_chain(effect, expected);
        }
        _ => {}
    }
}

/// CR 603.7c: Walk an effect (and any nested sub-ability
/// definitions) looking for `TargetFilter::LastCreated` in a target position.
/// Used by `resolve` to decide whether to snapshot `last_created_token_ids`
/// into the delayed ability's `targets` at creation time.
fn effect_references_last_created(effect: &Effect) -> bool {
    matches!(effect.target_filter(), Some(TargetFilter::LastCreated))
}

/// Every filter of `condition` that the creation-time binders rewrite, grouped
/// by ALTERNATIVE: the single `filter` of the zone-change family is one group;
/// each embedded `TriggerDefinition` is one group holding its four filter
/// slots (`valid_card`, `valid_source`, `valid_target`,
/// `valid_subject_player`), so a `WhenNextEvent`'s `or_trigger` — a second way
/// for the same delayed trigger to fire — is a second group. Within a group
/// every filter must match for the trigger to fire; across groups any one
/// group suffices. The phase conditions and the filterless `WhenLeavesPlay`
/// carry none. One enumeration for both binders and for
/// [`condition_cannot_match`], so a condition variant or a filter slot cannot
/// be bound by one and missed by another (review of PR #8881: the fourth slot
/// was missing from the first cut).
fn condition_filter_groups(condition: &mut DelayedTriggerCondition) -> Vec<Vec<&mut TargetFilter>> {
    fn trigger_filters(
        trigger: &mut crate::types::ability::TriggerDefinition,
    ) -> Vec<&mut TargetFilter> {
        [
            &mut trigger.valid_card,
            &mut trigger.valid_source,
            &mut trigger.valid_target,
            &mut trigger.valid_subject_player,
        ]
        .into_iter()
        .flatten()
        .collect()
    }
    match condition {
        DelayedTriggerCondition::WhenDies { filter, .. }
        | DelayedTriggerCondition::WhenLeavesPlayFiltered { filter, .. }
        | DelayedTriggerCondition::WhenEntersBattlefield { filter, .. }
        | DelayedTriggerCondition::WhenDiesOrExiled { filter, .. } => vec![vec![filter]],
        DelayedTriggerCondition::WheneverEvent { trigger, .. } => {
            vec![trigger_filters(trigger)]
        }
        DelayedTriggerCondition::WhenNextEvent {
            trigger,
            or_trigger,
            ..
        } => std::iter::once(trigger_filters(trigger))
            .chain(or_trigger.iter_mut().map(|alt| trigger_filters(alt)))
            .collect(),
        DelayedTriggerCondition::AtNextPhase { .. }
        | DelayedTriggerCondition::AtNextPhaseForPlayer { .. }
        | DelayedTriggerCondition::AtBeginningOfAddedPhase { .. }
        | DelayedTriggerCondition::AtBeginningOfGrantedTurn { .. }
        | DelayedTriggerCondition::WhenLeavesPlay { .. } => Vec::new(),
    }
}

/// Can no alternative of the condition match any more? A group with a
/// `TargetFilter::None` leaf (the bound form of a slot with no referent) can
/// never fire; a condition all of whose groups are dead — and that has at
/// least one — cannot fire at all. A condition without filters (the phase
/// family) is never dead by this test.
fn condition_cannot_match(filter_groups: &[Vec<&mut TargetFilter>]) -> bool {
    !filter_groups.is_empty()
        && filter_groups.iter().all(|group| {
            group
                .iter()
                .any(|filter| matches!(**filter, TargetFilter::None))
        })
}

/// CR 603.7c + CR 608.2k: A delayed triggered ability that refers to
/// "that creature/permanent" binds the single chosen object into the
/// condition filter. Runs AFTER the tracked-set condition rewrite, so
/// genuine "those cards" tracked-set forms (already `TrackedSet`) pass
/// through untouched; only an unbound `ParentTarget` (single-target
/// class, no tracked set) binds to the concrete object. Covers the whole
/// zone-change condition family so "that creature dies / leaves play /
/// enters" back-references all resolve identically.
fn bind_contextual_filter_to_condition(
    condition: &mut DelayedTriggerCondition,
    parent_targets: &[TargetRef],
) {
    for filter in condition_filter_groups(condition).into_iter().flatten() {
        bind_parent_target_filter(filter, parent_targets);
    }
}

/// CR 608.2c + CR 608.2b: Bind every `ParentTargetSlot { index }` this filter
/// reaches to the referent `resolve_slot` gives for that declared slot —
/// `SpecificObject` / `SpecificPlayer` — walking the same `And` / `Or` / `Not`
/// shape as `concrete_parent_target_filter`. A slot with no referent becomes
/// `TargetFilter::None`, the leaf that matches nothing, and the boolean
/// structure above it is simplified so that no legal alternative is lost
/// (CR 608.2b: "Other parts of the effect for which those targets are not
/// illegal may still affect them"):
/// - `And` with a `None` member can never match and becomes `None`;
/// - `Or` drops its `None` members and keeps the rest (a single survivor is
///   unwrapped), becoming `None` only when none remain;
/// - `Not` over `None` becomes `Any` — an exclusion of nothing excludes
///   nothing, the same decision `game::filter::normalize_contextual_filter`
///   takes for its direct-child `Not { ParentTargetSlot }` form; it is written
///   here rather than left to that normaliser because the normaliser indexes
///   the immediate parent's list, which is not the chain a slot numbers. A
///   `Not` over `Any` is the mirror image and becomes `None`, so a doubly
///   negated dead slot is still recognised as dead.
///
/// Whether the WHOLE condition can still match is decided afterwards by
/// [`condition_cannot_match`], per alternative. The simplification touches
/// only composites in which a slot was actually bound (the returned flag), so
/// a filter that carries no slot leaves this function exactly as it came.
///
/// A `Not` over a slot that resolves to a PLAYER stays `Not { SpecificPlayer }`
/// — "every player but that one" — as does an `Or` or `And` over live player
/// slots. The object axis has always evaluated those shapes; the player axis
/// (`trigger_matchers::player_matches_filter`) walks `Not`/`Or`/`And` too,
/// so the shape is judged and not read as the wildcard. Zero corpus carriers
/// in a delayed condition (walk of every
/// `CreateDelayedTrigger.condition`); pinned by
/// `parent_target_slot_delayed_condition_8758::a_not_over_a_bound_player_slot_excludes_only_that_player`.
fn bind_parent_slots_from_root(
    filter: &mut TargetFilter,
    resolve_slot: &dyn Fn(usize) -> Option<TargetRef>,
) -> bool {
    match filter {
        TargetFilter::ParentTargetSlot { index } => {
            *filter = match resolve_slot(*index) {
                Some(TargetRef::Object(id)) => TargetFilter::SpecificObject { id },
                Some(TargetRef::Player(id)) => TargetFilter::SpecificPlayer { id },
                None => TargetFilter::None,
            };
            true
        }
        TargetFilter::Not { filter: inner } => {
            let bound = bind_parent_slots_from_root(inner, resolve_slot);
            if bound {
                match inner.as_ref() {
                    TargetFilter::None => *filter = TargetFilter::Any,
                    TargetFilter::Any => *filter = TargetFilter::None,
                    _ => {}
                }
            }
            bound
        }
        TargetFilter::And { filters } => {
            // Every member is bound — no short-circuit — before the composite
            // is simplified.
            let mut bound = false;
            for member in filters.iter_mut() {
                bound |= bind_parent_slots_from_root(member, resolve_slot);
            }
            if bound
                && filters
                    .iter()
                    .any(|member| matches!(member, TargetFilter::None))
            {
                *filter = TargetFilter::None;
            }
            bound
        }
        TargetFilter::Or { filters } => {
            // Every member is bound — no short-circuit — before the composite
            // is simplified.
            let mut bound = false;
            for member in filters.iter_mut() {
                bound |= bind_parent_slots_from_root(member, resolve_slot);
            }
            if bound {
                filters.retain(|member| !matches!(member, TargetFilter::None));
                match filters.len() {
                    0 => *filter = TargetFilter::None,
                    1 => *filter = filters.remove(0),
                    _ => {}
                }
            }
            bound
        }
        // Catch-all on purpose, as in `reaches_bare_parent_target_bind`: only
        // the composites the binder recurses into matter here.
        _ => false,
    }
}

fn bind_parent_target_filter(filter: &mut TargetFilter, parent_targets: &[TargetRef]) {
    *filter = concrete_parent_target_filter(filter, parent_targets);
}

pub(crate) fn concrete_parent_target_filter(
    filter: &TargetFilter,
    parent_targets: &[TargetRef],
) -> TargetFilter {
    let filter = crate::game::filter::normalize_contextual_filter(filter, parent_targets);
    match filter {
        TargetFilter::ParentTarget => parent_targets_filter(parent_targets),
        // CR 603.7c + CR 608.2c: bind a `ParentTargetSlot { index }` filter to
        // the concrete parent object at that declared slot (single-slot analogue
        // of the `ParentTarget` arm). Out-of-range/empty slots fall back to
        // `Any`, matching `parent_targets_filter`'s empty case. Reached only from
        // the firing-time tracked-set bind (`change_zone`), whose
        // `parent_targets` is the delayed ability's chain-root snapshot; the
        // creation-time condition bind resolves slots through
        // `bind_parent_slots_from_root` before this runs (issue #8758).
        TargetFilter::ParentTargetSlot { index } => parent_targets
            .get(index)
            .map(|target| match target {
                TargetRef::Object(id) => TargetFilter::SpecificObject { id: *id },
                TargetRef::Player(id) => TargetFilter::SpecificPlayer { id: *id },
            })
            .unwrap_or(TargetFilter::Any),
        TargetFilter::Not { filter } => TargetFilter::Not {
            filter: Box::new(concrete_parent_target_filter(&filter, parent_targets)),
        },
        TargetFilter::Or { filters } => TargetFilter::Or {
            filters: filters
                .iter()
                .map(|filter| concrete_parent_target_filter(filter, parent_targets))
                .collect(),
        },
        TargetFilter::And { filters } => TargetFilter::And {
            filters: filters
                .iter()
                .map(|filter| concrete_parent_target_filter(filter, parent_targets))
                .collect(),
        },
        other => other,
    }
}

/// Would binding this filter with an EMPTY parent set reach
/// `concrete_parent_target_filter`'s `ParentTarget => parent_targets_filter` arm?
/// That arm rewrites the reference to `TargetFilter::Any`, so the bound filter
/// no longer refers to the parent at all: under `And` / `Or` it widens (the
/// trigger over-fires), under an odd number of `Not`s it over-excludes. Either
/// way the install cannot be faithful without a parent, so the guard in
/// [`resolve`] refuses every reference this recursion can reach (review of PR
/// #8749; the guard originally tested the top level only).
///
/// This mirrors the binder's recursion SHAPE — `And` / `Or` / `Not` and nothing
/// else — not its decision set. The nearest existing walkers,
/// `types::ability::filter_refs_parent_target` and
/// `types::ability::filter_requires_parent_target_object`, answer a different question
/// (does this tree reference a parent, for target inheritance and snapshotting)
/// and also descend into `TrackedSetFiltered` and `DistinctFrom`, which the
/// binder never rewrites; reusing either would refuse installs that bind fine.
///
/// The shapes that deliberately answer `false`:
/// - `Not { ParentTarget }` / `Not { ParentTargetSlot }`: claimed FIRST by
///   `game::filter::normalize_contextual_filter`, which turns an exclusion of no
///   parent objects into `Any` on purpose — the exclusion's own meaning, not a
///   widened reference. Only the DIRECT child form is claimed there; a
///   reference deeper under a `Not` is bound by the arm above. (Named, unpinned,
///   zero corpus carriers: `Not { Not { ParentTarget } }` therefore normalises to
///   `Not { Any }` and installs a trigger that can never fire.)
/// - `ParentTargetSlot { .. }`: never reaches this binder. `bind_parent_slots_from_root`
///   resolves every slot against the chain root first; a slot with no referent
///   becomes `None`, and `condition_cannot_match` refuses the install only when
///   no alternative of the condition can match (issue #8758, PR #8881).
/// - `TrackedSetFiltered { .. }`: the binder does not descend into it, so a
///   `ParentTarget` inside never degrades; unbound it under-matches, not over.
///
/// The one printed carrier of a nested reference is Rhino's Rampage,
/// `And { ParentTarget, Typed(creature an opponent controls) }`; it declares two
/// targets, and `reflexive_this_way_delayed_s25::rhinos_rampage_*` drive it end
/// to end. A new composite variant must be added to this match, to
/// `bind_parent_slots_from_root`'s, and to the binder's; none will remind you
/// of the others.
fn reaches_bare_parent_target_bind(filter: &TargetFilter) -> bool {
    match filter {
        TargetFilter::Not { filter: inner }
            if matches!(
                inner.as_ref(),
                TargetFilter::ParentTarget | TargetFilter::ParentTargetSlot { .. }
            ) =>
        {
            false
        }
        TargetFilter::ParentTarget => true,
        TargetFilter::And { filters } | TargetFilter::Or { filters } => {
            filters.iter().any(reaches_bare_parent_target_bind)
        }
        TargetFilter::Not { filter } => reaches_bare_parent_target_bind(filter),
        // Catch-all on purpose: `TargetFilter` has dozens of leaf variants and
        // the mirrored binder ends in `other => other` — only composites matter
        // here, and they are enumerated above.
        _ => false,
    }
}

fn parent_targets_filter(parent_targets: &[TargetRef]) -> TargetFilter {
    let targets: Vec<_> = parent_targets
        .iter()
        .map(|target| match target {
            TargetRef::Object(id) => TargetFilter::SpecificObject { id: *id },
            TargetRef::Player(id) => TargetFilter::SpecificPlayer { id: *id },
        })
        .collect();

    identity_filter(targets, TargetFilter::Any)
}

fn identity_filter(targets: Vec<TargetFilter>, empty: TargetFilter) -> TargetFilter {
    match targets.as_slice() {
        [] => empty,
        [target] => target.clone(),
        _ => TargetFilter::Or { filters: targets },
    }
}

fn bind_tracked_set_to_condition(condition: &mut DelayedTriggerCondition, real_id: TrackedSetId) {
    let filter = match condition {
        DelayedTriggerCondition::WhenDies { filter, .. }
        | DelayedTriggerCondition::WhenLeavesPlayFiltered { filter, .. }
        | DelayedTriggerCondition::WhenEntersBattlefield { filter, .. }
        | DelayedTriggerCondition::WhenDiesOrExiled { filter, .. } => filter,
        _ => return,
    };

    if matches!(filter, TargetFilter::Any) {
        *filter = TargetFilter::TrackedSet { id: real_id };
    } else {
        bind_tracked_set_subject_filter(filter, real_id);
    }
}

/// CR 603.7c + CR 608.2c: Bind the tracked referent at delayed creation
/// without discarding independent subject predicates, including controller.
fn bind_tracked_set_subject_filter(filter: &mut TargetFilter, real_id: TrackedSetId) {
    match filter {
        TargetFilter::ParentTarget
        | TargetFilter::TrackedSet {
            id: TrackedSetId(0),
        } => *filter = TargetFilter::TrackedSet { id: real_id },
        TargetFilter::And { filters } | TargetFilter::Or { filters } => {
            for child in filters {
                bind_tracked_set_subject_filter(child, real_id);
            }
        }
        TargetFilter::Not { filter } => bind_tracked_set_subject_filter(filter, real_id),
        _ => {}
    }
}

/// CR 603.7 + CR 202.3 + CR 608.2h: Snapshot QuantityRef leaves in the
/// delayed trigger's inner effect that depend on parent-resolution
/// context (the countered spell on the stack, the cast-time mana
/// snapshot, etc.). After this walker runs, the delayed trigger holds
/// no references to parent context — it fires self-contained, with
/// `Fixed` values everywhere.
///
/// Handles two scopes that the parser emits for "that spell" anaphors:
/// - `ObjectManaValue { CostPaidObject }` from "that spell's mana value"
/// - `ObjectManaValue { Target }` (treated identically)
///
/// Both resolve via the parent ability's `targets[0]` rather than the
/// standard resolver chain (which keys off `cost_paid_object` /
/// `current_trigger_event`, neither of which is set during a spell-card
/// resolution like Mana Drain or Mana Sculpt).
fn snapshot_parent_dependent_quantities(
    effect: &mut Effect,
    state: &GameState,
    ability: &ResolvedAbility,
    first_instruction_amount: Option<i32>,
) {
    match effect {
        Effect::Mana {
            produced:
                ManaProduction::Colorless { count }
                | ManaProduction::AnyOneColor { count, .. }
                | ManaProduction::AnyCombination { count, .. }
                | ManaProduction::AnyCombinationOfObjectColors { count, .. }
                | ManaProduction::ChosenColor { count, .. },
            ..
        } => {
            snapshot_quantity_expr(count, state, ability, first_instruction_amount);
        }
        Effect::DealDamage { amount, .. }
        | Effect::DamageAll { amount, .. }
        | Effect::DamageEachPlayer { amount, .. }
        | Effect::GainLife { amount, .. }
        | Effect::LoseLife { amount, .. } => {
            snapshot_quantity_expr(amount, state, ability, first_instruction_amount);
        }
        Effect::Draw { count: amount, .. }
        | Effect::Mill { count: amount, .. }
        | Effect::PutCounter { count: amount, .. } => {
            snapshot_quantity_expr(amount, state, ability, first_instruction_amount);
        }
        Effect::Pump {
            power, toughness, ..
        }
        | Effect::PumpAll {
            power, toughness, ..
        } => {
            snapshot_pt_value(power, state, ability, first_instruction_amount);
            snapshot_pt_value(toughness, state, ability, first_instruction_amount);
        }
        // CR 603.7c + CR 122.2: Snapshot counter-relative quantities inside
        // ChangeZone.enter_with_counters so the LKI-based counter count is
        // frozen at delayed trigger creation time (before step transition
        // clears the LKI cache).
        Effect::ChangeZone {
            enter_with_counters,
            ..
        } => {
            for (_, qty) in enter_with_counters.iter_mut() {
                snapshot_quantity_expr(qty, state, ability, first_instruction_amount);
            }
        }
        // CR 701.20a + CR 603.7a: a delayed reveal-until's match count ("until you reveal that many
        // creature cards" — Synthetic Destiny) is parent-dependent like any other payload count.
        Effect::RevealUntil { count, .. } => {
            snapshot_quantity_expr(count, state, ability, first_instruction_amount);
        }
        _ => {}
    }
}

/// Walks the delayed payload chain. `first_instruction_amount` is the creation-time amount
/// the payload's FIRST instruction's "that many" names (`None` leaves `EventContextAmount`
/// live); the position scope is decided here, once, so no leaf inspects chain position.
fn snapshot_parent_dependent_quantities_in_ability_chain(
    ability: &mut ResolvedAbility,
    state: &GameState,
    parent: &ResolvedAbility,
    first_instruction_amount: Option<i32>,
) {
    snapshot_parent_dependent_quantities(
        &mut ability.effect,
        state,
        parent,
        first_instruction_amount,
    );
    // CR 608.2c: Else replaces this instruction; sub and coin outcomes follow it.
    for (edge, child) in ability.child_links_mut() {
        let amount = match edge {
            crate::types::game_state::ChainStep::ElseAbility => first_instruction_amount,
            crate::types::game_state::ChainStep::SubAbility
            | crate::types::game_state::ChainStep::CoinFlipBranch { .. } => None,
        };
        snapshot_parent_dependent_quantities_in_ability_chain(child, state, parent, amount);
    }
}

fn snapshot_pt_value(
    value: &mut PtValue,
    state: &GameState,
    ability: &ResolvedAbility,
    first_instruction_amount: Option<i32>,
) {
    if let PtValue::Quantity(expr) = value {
        snapshot_quantity_expr(expr, state, ability, first_instruction_amount);
    }
}

/// Recursively walks a QuantityExpr tree, snapshotting any snapshottable
/// leaf to `Fixed { value }`. Non-snapshottable leaves pass through.
fn snapshot_quantity_expr(
    expr: &mut QuantityExpr,
    state: &GameState,
    ability: &ResolvedAbility,
    first_instruction_amount: Option<i32>,
) {
    snapshot_quantity_leaves(expr, &|qty| {
        snapshot_quantity_ref(qty, state, ability, first_instruction_amount)
    });
}

pub(super) fn snapshot_quantity_leaves(
    expr: &mut QuantityExpr,
    snapshot: &dyn Fn(&QuantityRef) -> Option<i32>,
) {
    match expr {
        QuantityExpr::Ref { qty } => {
            if let Some(value) = snapshot(qty) {
                *expr = QuantityExpr::Fixed { value };
            }
        }
        QuantityExpr::Offset { inner, .. }
        | QuantityExpr::ClampMin { inner, .. }
        | QuantityExpr::Multiply { inner, .. }
        | QuantityExpr::DivideRounded { inner, .. } => {
            snapshot_quantity_leaves(inner, snapshot);
        }
        QuantityExpr::Sum { exprs } | QuantityExpr::Max { exprs } => {
            for e in exprs.iter_mut() {
                snapshot_quantity_leaves(e, snapshot);
            }
        }
        QuantityExpr::Difference { left, right } => {
            snapshot_quantity_leaves(left, snapshot);
            snapshot_quantity_leaves(right, snapshot);
        }
        QuantityExpr::UpTo { max } => {
            snapshot_quantity_leaves(max, snapshot);
        }
        QuantityExpr::Power { exponent, .. } => {
            snapshot_quantity_leaves(exponent, snapshot);
        }
        QuantityExpr::Fixed { .. } => {}
    }
}

/// CR 603.7d + CR 603.7e + CR 109.5: "your" in a delayed phase watch is the
/// controller of the creating spell or ability, fixed now. Left as `Controller`,
/// the matcher would read a live source's current controller.
fn bind_phase_watch_controller(
    condition: &mut DelayedTriggerCondition,
    controller: crate::types::player::PlayerId,
) {
    if let DelayedTriggerCondition::WhenNextEvent {
        trigger,
        or_trigger,
        ..
    } = condition
    {
        for watch in std::iter::once(trigger).chain(or_trigger) {
            if watch.mode == crate::types::triggers::TriggerMode::Phase
                && watch.valid_target == Some(TargetFilter::Controller)
            {
                watch.valid_target = Some(TargetFilter::SpecificPlayer { id: controller });
            }
        }
    }
}

/// Resolve a single snapshottable QuantityRef leaf to a concrete value,
/// or return None if the ref is not snapshottable (caller leaves it
/// unchanged). Reads the parent ability's `targets[0]` for the spell
/// reference.
fn snapshot_quantity_ref(
    qty: &QuantityRef,
    state: &GameState,
    ability: &ResolvedAbility,
    first_instruction_amount: Option<i32>,
) -> Option<i32> {
    use crate::types::ability::ObjectScope;
    // CR 603.7a + CR 608.2c + CR 608.2h: "that many"/"that much" in the payload's first
    // instruction is the amount the creating resolution determined (`Some`, decided by the
    // chain walker); otherwise it stays live (`None`). Checked before the `ability.targets`
    // extraction below, which would short-circuit an untargeted parent (Synthetic Destiny).
    if matches!(qty, QuantityRef::EventContextAmount) {
        return first_instruction_amount;
    }
    // CR 603.7c + CR 400.7: CountersOn { Source } uses ability.source_id,
    // not targets — handle it before the target_object_id extraction which
    // early-returns None when targets is empty (common for dies triggers).
    if let QuantityRef::CountersOn {
        scope: ObjectScope::Source,
        counter_type,
    } = qty
    {
        let source_id = ability.source_id;
        // Mirrors resolve_counters_on_scope (quantity.rs:2778): live first,
        // LKI fallback.
        let live = state.objects.get(&source_id);
        let on_battlefield =
            live.is_some_and(|obj| obj.zone == crate::types::zones::Zone::Battlefield);
        if !on_battlefield {
            if let Some(lki) = state.lki_cache.get(&source_id) {
                return Some(crate::game::quantity::counter_count_from_map(
                    lki.counters.read(Reader::Ability),
                    counter_type.as_ref(),
                ));
            }
        }
        return live.map(|obj| {
            crate::game::quantity::counter_count_from_map(
                obj.counters(Reader::Ability),
                counter_type.as_ref(),
            )
        });
    }
    // CR 603.7c + CR 603.12 + CR 202.3e: A reflexive/delayed trigger that
    // references "that spell's mana value" (`ObjectManaValue` with the
    // demonstrative/anaphoric referent — Breeches, the Blastmaker's
    // "deals damage equal to that spell's mana value") carries no parent object
    // target: the spell lives in the creation-time trigger event (a `SpellCast`
    // whose source is the cast spell). Snapshot it from that event context now,
    // before the `ability.targets[0]` extraction below (which would early-return
    // `None` and leave the ref to evaluate to 0 at fire time, where
    // `current_trigger_event` is the later `CoinFlipped`). Falls through to the
    // target-based path when targets are present.
    if matches!(
        qty,
        QuantityRef::ObjectManaValue {
            scope: ObjectScope::Demonstrative | ObjectScope::Anaphoric,
        }
    ) && ability.targets.is_empty()
    {
        // CR 603.10a + CR 608.2h + CR 708.2a: when the creation event is a
        // battlefield departure, "its mana value" is the departed permanent's
        // last-known mana value (0 if it was face down), never the card as it
        // now sits in its new zone.
        if let Some(
            event @ GameEvent::ZoneChanged {
                from: Some(Zone::Battlefield),
                ..
            },
        ) = state.current_trigger_event.as_ref()
        {
            match crate::types::game_state::battlefield_departure_trigger_source_context(event) {
                BattlefieldDepartureSourceContext::Present(context) => {
                    return Some(i32::try_from(context.lki.mana_value).unwrap_or(i32::MAX));
                }
                BattlefieldDepartureSourceContext::Malformed => return Some(0),
                BattlefieldDepartureSourceContext::Absent => {}
            }
        }
        if let Some(spell_id) = state
            .current_trigger_event
            .as_ref()
            .and_then(crate::game::targeting::extract_source_from_event)
        {
            // CR 202.3d + CR 202.3e + CR 702.102b: snapshot "that spell's mana value"
            // through the split-aware authority — a FUSED split spell freezes its
            // COMBINED mana value (both halves), and every other spell freezes its own
            // cost with the chosen X (`spell_mana_value`'s non-fused arm is the same
            // `mana_value_with_x(zone, cost_x_paid)` read).
            return state
                .objects
                .get(&spell_id)
                .map(|obj| obj.spell_mana_value() as i32);
        }
    }
    let target_object_id = ability.targets.iter().find_map(|t| match t {
        TargetRef::Object(id) => Some(*id),
        _ => None,
    })?;
    match qty {
        // CR 608.2c + CR 608.2k: All four target-bound object-scope variants
        // (`CostPaidObject` cost/trigger referent, `Target` first-target slot,
        // `Anaphoric` pronoun and `Demonstrative` noun-phrase
        // instruction-order referents) bake to the parent's first object target
        // at snapshot time. `Demonstrative` carries the bare-anaphoric
        // possessives ("that spell's mana value", Mana Drain class) that
        // `classify_possessive_referent` routes off `CostPaidObject`; snapshot
        // baking must preserve the prior behavior — read the parent target's
        // mana value now and freeze it as `Fixed` — or the delayed trigger
        // fires later with an empty context and produces 0.
        QuantityRef::ObjectManaValue {
            scope: ObjectScope::CostPaidObject,
        }
        | QuantityRef::ObjectManaValue {
            scope: ObjectScope::Target,
        }
        | QuantityRef::ObjectManaValue {
            scope: ObjectScope::Anaphoric,
        }
        | QuantityRef::ObjectManaValue {
            scope: ObjectScope::Demonstrative,
        } => {
            // CR 608.2h + CR 400.7: a target that has left the zone it was
            // announced in answers with that incarnation's last known
            // information, which keeps a spell's (or spell copy's, CR 707.10)
            // chosen X (CR 202.3e).
            let departed = ability
                .targets
                .iter()
                .position(|t| matches!(t, TargetRef::Object(_)))
                .and_then(|slot| ability.target_pin_at(slot))
                .filter(|pin| !pin.is_current(state))
                .and_then(|pin| {
                    crate::game::filter::exit_lki_for_incarnation(
                        state,
                        pin.object_id,
                        pin.incarnation,
                    )
                });
            if let Some(lki) = departed {
                return Some(lki.mana_value as i32);
            }
            // Read live state first, LKI as fallback, 0 if neither.
            // CR 202.3e: include cost_x_paid for on-stack spells.
            let value = state
                .objects
                .get(&target_object_id)
                // CR 202.3d + CR 709.4b: the target object may be in a non-stack
                // zone (a targeted card in a graveyard), where a split card's mana
                // value is its combined halves; CR 202.3e: chosen X on the stack.
                .map(|obj| obj.effective_mana_value() as i32)
                .or_else(|| {
                    state
                        .lki_cache
                        .get(&target_object_id)
                        .map(|lki| lki.mana_value as i32)
                })
                .unwrap_or(0);
            Some(value)
        }
        QuantityRef::ManaSpentToCast {
            scope: crate::types::ability::CastManaObjectScope::TriggeringSpell,
            metric,
        } => {
            let filter_ctx =
                crate::game::filter::FilterContext::from_source(state, ability.source_id);
            // Latch routing is identity-gated inside the resolver: it engages
            // only if the parent's target IS the latched trigger source.
            crate::game::quantity::resolve_mana_spent_to_cast_metric(
                state,
                target_object_id,
                metric,
                &filter_ctx,
                ability.trigger_source.as_ref(),
            )
            .or(Some(0))
        }
        _ => None,
    }
}

/// Bind a tracked set to an effect's target filter, resolve origin zone,
/// and upgrade ChangeZone → ChangeZoneAll if needed.
///
/// Three responsibilities:
/// 1. Resolve TrackedSetId(0) sentinel → TrackedSetId(real_id)
/// 2. Bind TargetFilter::Any → TrackedSet(real_id) for implicit pronouns
/// 3. Preserve the parsed `origin` (Battlefield for token cleanup, Exile for
///    cross-clause exiled-card references). When unset, `change_zone::resolve_all`
///    derives scan zones from tracked-set members at firing time.
fn bind_tracked_set_to_effect(effect: &mut Effect, real_id: TrackedSetId) {
    match effect {
        Effect::ChangeZoneAll {
            origin: _, target, ..
        } => {
            if matches!(target, TargetFilter::Any) {
                *target = TargetFilter::TrackedSet { id: real_id };
            } else {
                target.rebind_tracked_set_sentinel(real_id);
            }
        }
        // CR 603.7c + CR 608.2c: Pin the tracked-set sentinel `TrackedSetId(0)` to
        // the concrete `real_id` inside the mass-destroy target filter at
        // delayed-trigger CREATION, so end-step resolution reads THIS ability's
        // frozen population and never falls back to `matches_target_filter`'s live
        // `max_by_key` scan (which would pick a later, unrelated tracked set — the
        // Maddening Imp cross-resolution collision). Reuses the existing
        // `TargetFilter::rebind_tracked_set_sentinel` (types/ability.rs) — the
        // single authority for rewriting `TrackedSet{0}`/`TrackedSetFiltered{0}` →
        // concrete inside a filter (recursing And/Or/Not).
        Effect::DestroyAll { target, .. }
        | Effect::Sacrifice {
            target,
            count: crate::types::ability::SacrificeSelection::EntireReferent,
            ..
        } => {
            target.rebind_tracked_set_sentinel(real_id);
        }
        // Upgrade ChangeZone → ChangeZoneAll: ChangeZone uses ability.targets (empty for
        // delayed triggers), so it would move nothing. ChangeZoneAll scans by filter.
        Effect::ChangeZone {
            // CR 608.2c: the instruction's performer survives the upgrade.
            actor,
            destination,
            origin,
            target,
            enters_under,
            enter_tapped,
            enters_attacking,
            enter_with_counters,
            face_down_profile,
            // Named so a new field forces a decision here; these have no
            // `ChangeZoneAll` counterpart and are dropped as before.
            owner_library: _,
            enter_transformed: _,
            up_to: _,
            conditional_enter_with_counters,
            enters_modified_if: _,
            library_shuffle: _,
        } => {
            let bound_target = match target {
                TargetFilter::TrackedSet {
                    id: TrackedSetId(0),
                }
                | TargetFilter::Any => TargetFilter::TrackedSet { id: real_id },
                TargetFilter::TrackedSet { id } => TargetFilter::TrackedSet { id: *id },
                TargetFilter::TrackedSetFiltered { .. } => {
                    let mut bound_target = (*target).clone();
                    bound_target.rebind_tracked_set_sentinel(real_id);
                    bound_target
                }
                // CR 400.7 + CR 603.7c: keeping `SelfRef` inside the set pins the return to the source incarnation latched at creation, so a card re-exiled meanwhile is a new object.
                TargetFilter::ParentTarget
                | TargetFilter::ParentTargetSlot { .. }
                | TargetFilter::SelfRef => TargetFilter::TrackedSetFiltered {
                    id: real_id,
                    filter: Box::new(target.clone()),
                    caused_by: None,
                },
                _ => TargetFilter::TrackedSet { id: real_id },
            };
            *effect = Effect::ChangeZoneAll {
                actor: actor.clone(),
                origin: *origin,
                destination: *destination,
                target: bound_target,
                enters_under: enters_under.clone(),
                enter_tapped: *enter_tapped,
                // CR 508.4: a creature returned "attacking" keeps that instruction through the tracked-set upgrade.
                enters_attacking: *enters_attacking,
                enter_with_counters: enter_with_counters.clone(),
                conditional_enter_with_counters: conditional_enter_with_counters.clone(),
                face_down_profile: face_down_profile.clone(),
                library_position: None,
                library_shuffle: Default::default(),
                random_order: false,
                // CR 303.4f: a `ChangeZone` has no host restriction to carry over.
                host_restriction: None,
            };
        }
        _ => {}
    }
}

fn bind_tracked_set_to_ability_definition(ability: &mut AbilityDefinition, real_id: TrackedSetId) {
    bind_tracked_set_to_effect(&mut ability.effect, real_id);
    if let Effect::CreateDelayedTrigger { effect, .. } = &mut *ability.effect {
        bind_tracked_set_to_ability_definition(effect, real_id);
    }
    if let Some(sub_ability) = ability.sub_ability.as_mut() {
        bind_tracked_set_to_ability_definition(sub_ability, real_id);
    }
    if let Some(else_ability) = ability.else_ability.as_mut() {
        bind_tracked_set_to_ability_definition(else_ability, real_id);
    }
    for mode in &mut ability.mode_abilities {
        bind_tracked_set_to_ability_definition(mode, real_id);
    }
}

fn bind_tracked_set_to_ability_chain(ability: &mut ResolvedAbility, real_id: TrackedSetId) {
    bind_tracked_set_to_effect(&mut ability.effect, real_id);
    if let Effect::CreateDelayedTrigger { effect, .. } = &mut ability.effect {
        bind_tracked_set_to_ability_definition(effect, real_id);
    }
    for (_, child) in ability.child_links_mut() {
        bind_tracked_set_to_ability_chain(child, real_id);
    }
    for mode in &mut ability.mode_abilities {
        bind_tracked_set_to_ability_definition(mode, real_id);
    }
}

/// CR 400.7 + CR 603.7c: True when `filter` is an anaphor that names the
/// parent's chosen OBJECT, and is therefore a referent an incarnation pin can
/// govern.
///
/// Deliberately NARROWER than `types::ability::filter_refs_parent_target`, which also
/// admits `ParentTargetController` / `ParentTargetOwner`. Those derive a
/// `TargetRef::Player`, not an object: under CR 608.2h they are built to
/// survive the referent's departure (`ability_utils::parent_target_controller`
/// prefers the LKI controller once the object is off-battlefield), and owner is
/// invariant under CR 108.3. Pinning them could only suppress a correct result.
///
/// Recurses compound filters for the same reason `filter_refs_parent_target`
/// does, so a wrapped anaphor is still found.
///
/// ALSO USED BY `trigger_names_referent_zone_change` to decide whether an
/// embedded trigger definition names the REFERENT. Keeping `ParentTargetSlot`
/// in the `true` arm is load-bearing there: it is what withholds the pin from
/// `stolen uniform` (`WhenNextEvent { ChangesController, valid_card:
/// ParentTargetSlot }`), the only delayed slot card in the data. Narrowing this
/// arm would silently start pinning it.
///
/// `_ => false` IS CORRECT HERE. `TargetFilter` is a broad, open enum and the
/// shipped template ends the same way. Do NOT try to exhaust it.
pub(super) fn filter_refs_parent_object_anaphor(filter: &TargetFilter) -> bool {
    filter_refs_parent_object_anaphor_in(filter, HostRelation::Dependency)
}

/// CR 603.7c: Whether the filter names the referent as the CONDITION'S MOVING
/// SUBJECT. An attachment host reached through `AttachedTo { to: Host { .. } }`
/// is a DEPENDENCY of the payload (the set of attachments to move), not the
/// object whose zone change the condition names: "when the Aura leaves" is the
/// Aura's own move, while "when the creature it enchants leaves" is a
/// dependency the payload must still be pinned against.
pub(super) fn filter_names_parent_object_subject(filter: &TargetFilter) -> bool {
    filter_refs_parent_object_anaphor_in(filter, HostRelation::Subject)
}

/// Which question a parent-anaphor walk answers.
#[derive(Clone, Copy, PartialEq, Eq)]
enum HostRelation {
    /// Does the filter DEPEND on the parent object at all (payload pins)?
    Dependency,
    /// Does the filter name the parent as the condition's moving subject?
    Subject,
}

fn filter_refs_parent_object_anaphor_in(filter: &TargetFilter, relation: HostRelation) -> bool {
    match filter {
        TargetFilter::ParentTarget | TargetFilter::ParentTargetSlot { .. } => true,
        // CR 608.2h + CR 108.3: these derive a PLAYER, not an object.
        TargetFilter::ParentTargetController | TargetFilter::ParentTargetOwner => false,
        TargetFilter::Typed(typed) => {
            // `Typed { controller: ParentTargetController }` selects objects BY
            // the parent's controller; the referent being filtered is not the
            // parent's object, so it is NOT a parent object anaphor.
            typed
                .properties
                .iter()
                .any(|prop| prop_refs_parent_object_anaphor_in(prop, relation))
        }
        TargetFilter::Or { filters } | TargetFilter::And { filters } => filters
            .iter()
            .any(|f| filter_refs_parent_object_anaphor_in(f, relation)),
        TargetFilter::Not { filter } => filter_refs_parent_object_anaphor_in(filter, relation),
        TargetFilter::TrackedSetFiltered { filter, .. } => {
            filter_refs_parent_object_anaphor_in(filter, relation)
        }
        _ => false,
    }
}

/// The property arm of [`filter_refs_parent_object_anaphor_in`]. Recurses into
/// `Not` / `AnyOf`, matching `filter_refs_parent_target`, so the incarnation pin
/// follows every shape the target freeze does.
fn prop_refs_parent_object_anaphor_in(
    prop: &crate::types::ability::FilterProp,
    relation: HostRelation,
) -> bool {
    match prop {
        crate::types::ability::FilterProp::DistinctFrom { reference } => {
            filter_refs_parent_object_anaphor_in(reference, relation)
        }
        // CR 701.3a: a mass object set defined by attachment to the
        // parent object ("Auras attached to that creature") names the
        // parent inside the host filter. `ability_pins_object_anaphor`
        // reads this function to decide whether the creation snapshot
        // records `target_incarnations`, so missing this arm loses the
        // incarnation pin the delayed payload needs at resolution.
        crate::types::ability::FilterProp::AttachedTo {
            to: crate::types::ability::AttachmentReferent::Host { filter },
        } => {
            relation == HostRelation::Dependency
                && filter_refs_parent_object_anaphor_in(filter, relation)
        }
        // CR 603.7c + CR 400.7: a history relation to the parent object is a
        // DEPENDENCY of the payload, like the attachment host above. Without
        // the pin, a target that changed zones would read as its new object,
        // which blocked nothing (CR 608.2i, Gaze of the Gorgon's ruling).
        crate::types::ability::FilterProp::CombatRelation {
            subject: crate::types::ability::CombatRelationSubject::AnaphoricTarget,
            ..
        } => relation == HostRelation::Dependency,
        crate::types::ability::FilterProp::Not { prop } => {
            prop_refs_parent_object_anaphor_in(prop, relation)
        }
        crate::types::ability::FilterProp::AnyOf { props } => props
            .iter()
            .any(|prop| prop_refs_parent_object_anaphor_in(prop, relation)),
        _ => false,
    }
}

/// CR 400.7 + CR 603.7c: True when this embedded trigger definition names a zone
/// change OF THE REFERENT — i.e. the delayed trigger fires *because* the pinned
/// object moved zones.
///
/// TWO-STEP, ANAPHOR FIRST. Step 1 asks whether the trigger names the referent
/// at all; measured, that is true for 3 of the 46 embedded trigger definitions
/// in this class, so 43 are answered without inspecting the mode. Step 2 asks
/// whether the named event moves it.
///
/// Step 1 must read the PARSER-EMITTED filters — `bind_contextual_filter_to_condition`
/// rewrites all three `valid_*` slots. See the call site at the top of `resolve`.
fn trigger_names_referent_zone_change(trigger: &crate::types::ability::TriggerDefinition) -> bool {
    let names_referent = [
        &trigger.valid_card,
        &trigger.valid_source,
        &trigger.valid_target,
    ]
    .into_iter()
    .flatten()
    .any(filter_names_parent_object_subject);

    names_referent && !mode_provably_leaves_referent_in_place(&trigger.mode)
}

/// CR 400.7: Modes VERIFIED not to move the object they name.
///
/// THE DEFAULT IS DELIBERATELY THE SAFE DIRECTION. `TriggerMode` has 171
/// variants with no `Enters` and no `Dies` — enters-the-battlefield and dies are
/// BOTH `ChangesZone` — and roughly forty are arguably zone changes
/// (`ChangesZone`, `ChangesZoneAll`, `LeavesBattlefield`, `Exiled`,
/// `Sacrificed`, `Destroyed`, `Milled*`, `Discarded*`, `Drawn`, `Championed`,
/// `Foretell`, `NinjutsuActivated`, `Cycled*`, `Devoured`, `Exploited`,
/// `EntersOr*`, `HauntedCreatureDies`, …). Enumerating the dangerous set means
/// adjudicating each against CR with no card driving it, and a missed one
/// silently PINS a referent the condition expects to have moved.
///
/// So this allowlist names only what is verified SAFE, and everything else falls
/// to `false` here (=> treated as a zone change => pin withheld => the card
/// keeps its pre-existing behavior). An unrecognized mode can cost coverage on a
/// future card; it can never break one. That asymmetry is the point.
///
/// Measured at the pinned card-data: the only modes that co-occur with a parent
/// object anaphor in this class are `DamageDone` (long river lurker, niko aris)
/// and `Attacks` (okoye, mighty and adored) — combat/damage events, which per
/// CR 120 and CR 506/508 move nothing between zones. All 3 pairs therefore still
/// pin, so this shape costs ZERO coverage today relative to an exhaustive match.
fn mode_provably_leaves_referent_in_place(mode: &crate::types::triggers::TriggerMode) -> bool {
    matches!(
        mode,
        crate::types::triggers::TriggerMode::DamageDone
            | crate::types::triggers::TriggerMode::Attacks
    )
}

/// CR 603.7c + CR 400.7e: True when this delayed trigger's own condition names a
/// ZONE CHANGE OF THE REFERENT ITSELF — in EITHER direction.
///
/// CR 603.7c's operative test is whether the object is "no longer in the zone
/// it's expected to be in at the time the delayed triggered ability resolves".
/// For "when that creature dies this turn, return that card…" the expected zone
/// IS the graveyard; for "when an exiled card enters the battlefield this way,
/// put counters on it" (Lagrella) the expected zone IS the battlefield. In both
/// the referent is exactly where it belongs, and CR 400.7e explicitly grants
/// that such an ability "can find the new object that it became in the zone it
/// moved to … if that zone is a public zone".
///
/// DIRECTION-AGNOSTIC BY DESIGN. An earlier revision named this "…departure" and
/// answered `WhenEntersBattlefield => false` on the strength of the name. That
/// is wrong by this function's own criterion: `zones.rs` bumps the incarnation
/// UNCONDITIONALLY on `to == Zone::Battlefield`, so an entry condition
/// guarantees the creation-time pin is stale at 100% of firings, exactly as a
/// death condition does. Pinning either turns the card into a permanent no-op
/// (Saffi Eriksdotter, Adarkar Valkyrie, Cryptek, Together Forever,
/// Whippoorwill, Fatal Fissure, Lagrella the Magpie).
///
/// THE DISCRIMINATOR IS THE PARSER-EMITTED CONDITION'S OWN FILTER — not the
/// runtime-bound one. This function MUST be called before
/// `bind_tracked_set_to_condition` and `bind_contextual_filter_to_condition`,
/// which rewrite `ParentTarget` to `TrackedSet` / `SpecificObject` / `Any` and
/// erase the anaphor entirely. See the call site at the top of `resolve`.
/// A condition filtered on `SelfRef` names the SOURCE's departure (Animate
/// Dead's Aura leaving, Golden Guardian's own death), which leaves the
/// referent's expected zone unchanged, so those still pin.
///
/// EXHAUSTIVE, NO WILDCARD ARM. A new `DelayedTriggerCondition` variant must
/// fail to compile here until someone decides its referent's expected zone.
/// Adding `_ => false` would let a future variant silently inherit the wrong
/// assumption — precisely the defect that produced the `WhenEntersBattlefield`
/// arm above.
fn condition_names_referent_zone_change(condition: &DelayedTriggerCondition) -> bool {
    match condition {
        // Phase-based: the referent is expected wherever it was at creation.
        DelayedTriggerCondition::AtNextPhase { .. }
        | DelayedTriggerCondition::AtNextPhaseForPlayer { .. }
        | DelayedTriggerCondition::AtBeginningOfAddedPhase { .. }
        | DelayedTriggerCondition::AtBeginningOfGrantedTurn { .. } => false,

        // The condition IS the referent's zone change when it is filtered on the
        // referent; filtered on `SelfRef` it is the SOURCE's zone change.
        // `WhenEntersBattlefield` gets IDENTICAL treatment to the departure
        // family — an entry moves the referent exactly as a departure does.
        DelayedTriggerCondition::WhenDies { filter, .. }
        | DelayedTriggerCondition::WhenLeavesPlayFiltered { filter, .. }
        | DelayedTriggerCondition::WhenDiesOrExiled { filter, .. }
        | DelayedTriggerCondition::WhenEntersBattlefield { filter, .. } => {
            filter_names_parent_object_subject(filter)
        }

        // Names a specific object leaving; that object is the referent.
        // (0 in-class pairs today — decided here so it cannot silently appear.)
        DelayedTriggerCondition::WhenLeavesPlay { .. } => true,

        // Delegate to the embedded trigger definition(s).
        DelayedTriggerCondition::WheneverEvent { trigger, .. } => {
            trigger_names_referent_zone_change(trigger)
        }
        DelayedTriggerCondition::WhenNextEvent {
            trigger,
            or_trigger,
            ..
        } => {
            trigger_names_referent_zone_change(trigger)
                || or_trigger
                    .as_deref()
                    .is_some_and(trigger_names_referent_zone_change)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::game_object::GameObject;
    use crate::types::ability::{
        AbilityDefinition, AbilityKind, BounceSelection, ControllerRef, DamageKindFilter,
        DelayedTriggerCondition, DelayedTriggerLifetime, Effect, ExtraPhaseAnchor,
        ExtraPhaseRecipient, ManaProduction, ObjectScope, ParentTargetMissingReason, PtValue,
        QuantityExpr, QuantityRef, TargetReadOrigin, TriggerDefinition, TypedFilter,
    };
    use crate::types::identifiers::{CardId, ExtraPhaseId, ObjectId, TrackedSetId};
    use crate::types::mana::ManaCost;
    use crate::types::phase::{Phase, PhaseGroup, TurnSegment};
    use crate::types::player::PlayerId;
    use crate::types::triggers::{PlaneswalkRole, TriggerMode};

    /// CR 608.2c + CR 603.7c: a lose-control watch on the bare `ParentTarget`
    /// anaphor ("When you lose control of that Equipment", Ogre Geargrabber)
    /// binds the chain's sole declared object target, read from the chain root.
    /// A chain with two declared slots names no single object, and a chain with
    /// none names nothing: neither installs (the #8721 over-fire guard for this
    /// shape). No printed card has the refused shapes; they are the fail-closed
    /// floor under the binding, not coverage of a live card.
    #[test]
    fn a_lose_control_parent_watch_binds_only_a_sole_declared_object_target() {
        fn run(root: &[usize], sub: &[usize]) -> (GameState, Vec<ObjectId>) {
            let mut state = GameState::new_two_player(42);
            let ids: Vec<ObjectId> = [10u64, 11]
                .iter()
                .map(|card| {
                    crate::game::zones::create_object(
                        &mut state,
                        CardId(*card),
                        PlayerId(1),
                        format!("Equipment {card}"),
                        Zone::Battlefield,
                    )
                })
                .collect();
            let pick = |slots: &[usize]| -> Vec<TargetRef> {
                slots
                    .iter()
                    .map(|slot| TargetRef::Object(ids[*slot]))
                    .collect()
            };
            let trigger = TriggerDefinition::new(TriggerMode::ChangesController {
                side: crate::types::triggers::ControlChangeSide::Loses,
            })
            .valid_card(TargetFilter::ParentTarget);
            let mut ability = ResolvedAbility::new(
                Effect::CreateDelayedTrigger {
                    condition: DelayedTriggerCondition::WhenNextEvent {
                        trigger: Box::new(trigger),
                        or_trigger: None,
                        lifetime: DelayedTriggerLifetime::Persistent,
                    },
                    effect: Box::new(AbilityDefinition::new(
                        AbilityKind::Spell,
                        Effect::UnattachAll {
                            attachment: TargetFilter::ParentTarget,
                            target: TargetFilter::Any,
                        },
                    )),
                    uses_tracked_set: false,
                },
                pick(root),
                ObjectId(1),
                PlayerId(0),
            );
            if !sub.is_empty() {
                ability.sub_ability = Some(Box::new(ResolvedAbility::new(
                    Effect::Bounce {
                        target: TargetFilter::ParentTarget,
                        destination: None,
                        selection: BounceSelection::Targeted,
                    },
                    pick(sub),
                    ObjectId(1),
                    PlayerId(0),
                )));
            }
            let mut events = Vec::new();
            resolve(&mut state, &ability, &mut events).expect("resolve");
            (state, ids)
        }

        // One declared slot: installs, bound to it at its current incarnation.
        let (state, ids) = run(&[0], &[]);
        assert_eq!(state.delayed_triggers.len(), 1, "the sole slot binds");
        let installed = &state.delayed_triggers[0];
        let DelayedTriggerCondition::WhenNextEvent { trigger, .. } = &installed.condition else {
            panic!("unexpected condition {:?}", installed.condition);
        };
        assert_eq!(
            trigger.valid_card,
            Some(TargetFilter::SpecificObject { id: ids[0] })
        );
        assert_eq!(
            installed.ability.context.delayed_watch_incarnation,
            Some(ObjectIncarnationRef::from_object(&state.objects[&ids[0]]))
        );

        // Two declared slots: "that Equipment" names no single object.
        let (state, _) = run(&[0], &[1]);
        assert!(
            state.delayed_triggers.is_empty(),
            "two declared slots must not bind either one"
        );

        // No declared slot: the empty-parent refusal holds for this shape.
        let (state, _) = run(&[], &[]);
        assert!(
            state.delayed_triggers.is_empty(),
            "no declared slot must not widen the watch"
        );
    }

    /// CR 603.7c (issue #8721): the over-fire guard covers `WhenNextEvent`, not
    /// only `WheneverEvent`.
    ///
    /// A POLICY PIN, not behaviour coverage, and labelled as one before anyone
    /// asks: it builds a `ResolvedAbility` by hand and calls `resolve` directly
    /// rather than driving `GameScenario`/`GameRunner`. That is unavoidable here —
    /// the refusal path is corpus-unreachable (see below), so no printed card can
    /// drive it, and a test that cannot be driven from a card is the one place a
    /// hand-built ability is the honest instrument rather than a shortcut.
    ///
    /// Both conditions are bound by the same `bind_contextual_filter_to_condition`
    /// call, whose empty-parent rewrite turns `ParentTarget` into
    /// `TargetFilter::Any`. The guard above therefore has to see both, or a
    /// `WhenNextEvent` with a bare `ParentTarget` and no chosen target installs a
    /// trigger that fires on every matching event instead of on one object.
    ///
    /// The EXTENSION's refusal path is not reached by any card today. The older
    /// `WheneverEvent` arm's INPUT SHAPE is live (MEASURED: 15 corpus cards carry
    /// a bare `ParentTarget` in a `WheneverEvent` trigger filter, across
    /// `valid_card` and `valid_source`), so the `(false, false)` case below is a
    /// printed shape rather than an invention. Whether one of those 15 reaches
    /// the refusal with an empty `ability.targets` is UNMEASURED — the same gap
    /// this file states for the four filter-carrying variants, held to the same
    /// standard. For `WhenNextEvent` the only corpus
    /// carriers are the two cards this PR itself creates, and both resolve with
    /// non-empty `ability.targets`, so that half is unreachable from a printed
    /// card. The extension exists so the parser-side decline (a
    /// chain with no declared object referent is left unwrapped) stays TRUE if a
    /// card ever does reach it — it is the fail-closed floor under that decision,
    /// not coverage of a live defect.
    ///
    /// Both directions, because either half alone is trivially satisfiable: a
    /// guard that refuses everything passes the first assertion, one that refuses
    /// nothing passes the second. Both directions run over BOTH conditions —
    /// an earlier version ran the positive control on `WhenNextEvent` only, which
    /// a guard refusing every `WheneverEvent` unconditionally would still pass.
    ///
    /// Not covered, and named rather than implied: the `or_trigger` slot that
    /// this arm also feeds through the same rewrite. MEASURED over the corpus, no
    /// `WhenNextEvent.or_trigger` in the corpus carries a `ParentTarget` or
    /// `ParentTargetSlot` filter, so there is nothing to drive it with today.
    /// (Stated without a total on purpose: an earlier revision quoted a count of
    /// all `WhenNextEvent` conditions that was already stale one round later,
    /// because this PR's own card set had changed underneath it.)
    #[test]
    fn the_over_fire_guard_covers_both_delayed_conditions() {
        // `on_or_trigger` puts the bare `ParentTarget` in the ALTERNATIVE slot
        // instead of the primary one. Without that case the `.chain(or_trigger)`
        // in the guard is executing code no probe can fall: deleting it would
        // leave every assertion green while a `WhenNextEvent` whose `or_trigger`
        // carries a bare `ParentTarget` installs and fires on everything.
        fn condition(next: bool, on_or_trigger: bool) -> DelayedTriggerCondition {
            let bare = || {
                Box::new(
                    TriggerDefinition::new(TriggerMode::SpellCast)
                        .valid_card(TargetFilter::ParentTarget),
                )
            };
            let harmless = || {
                Box::new(
                    TriggerDefinition::new(TriggerMode::SpellCast)
                        .valid_card(TargetFilter::Controller),
                )
            };
            if next {
                let (trigger, or_trigger) = if on_or_trigger {
                    (harmless(), Some(bare()))
                } else {
                    (bare(), None)
                };
                DelayedTriggerCondition::WhenNextEvent {
                    trigger,
                    or_trigger,
                    lifetime: crate::types::ability::DelayedTriggerLifetime::ThisTurn,
                }
            } else {
                DelayedTriggerCondition::WheneverEvent {
                    trigger: bare(),
                    expiry: crate::types::ability::WheneverEventExpiry::default(),
                }
            }
        }

        for (next, on_or_trigger) in [(false, false), (true, false), (true, true)] {
            let mut state = GameState::new_two_player(42);
            let ability = ResolvedAbility::new(
                Effect::CreateDelayedTrigger {
                    condition: condition(next, on_or_trigger),
                    effect: Box::new(AbilityDefinition::new(
                        AbilityKind::Spell,
                        Effect::Draw {
                            count: QuantityExpr::Fixed { value: 1 },
                            target: TargetFilter::Controller,
                        },
                    )),
                    uses_tracked_set: false,
                },
                vec![],
                ObjectId(1),
                PlayerId(0),
            );
            let mut events = Vec::new();
            resolve(&mut state, &ability, &mut events).expect("resolution must not error");
            assert!(
                state.delayed_triggers.is_empty(),
                "next={next} or_trigger={on_or_trigger}: a bare ParentTarget with no chosen target must not install — \
                 the empty-parent rewrite would widen it to Any"
            );
        }

        // Positive control: the same condition WITH a chosen target installs, so
        // the guard is not simply refusing everything. Over BOTH conditions, or
        // a guard that refuses every `WheneverEvent` outright would pass.
        for next in [false, true] {
            let mut state = GameState::new_two_player(42);
            let ability = ResolvedAbility::new(
                Effect::CreateDelayedTrigger {
                    condition: condition(next, false),
                    effect: Box::new(AbilityDefinition::new(
                        AbilityKind::Spell,
                        Effect::Draw {
                            count: QuantityExpr::Fixed { value: 1 },
                            target: TargetFilter::Controller,
                        },
                    )),
                    uses_tracked_set: false,
                },
                vec![crate::types::ability::TargetRef::Object(ObjectId(9))],
                ObjectId(1),
                PlayerId(0),
            );
            let mut events = Vec::new();
            resolve(&mut state, &ability, &mut events).expect("resolution must not error");
            assert_eq!(
                state.delayed_triggers.len(),
                1,
                "next={next}: a chosen target binds ParentTarget to that object, so the trigger \
             installs"
            );
        }
    }

    /// CR 603.7a: two resolutions of one creating ability make the same delayed ability, whatever
    /// object each binds.
    #[test]
    fn delayed_origin_is_read_before_the_creation_bindings() {
        let mut state = GameState::new_two_player(42);
        let new_object = |state: &mut GameState, card: u64, zone| {
            crate::game::zones::create_object(
                state,
                CardId(card),
                PlayerId(0),
                format!("Object {card}"),
                zone,
            )
        };
        let source = new_object(&mut state, 1, Zone::Battlefield);
        state.objects.get_mut(&source).unwrap().base_printed_ref =
            Some(crate::types::card::PrintedCardRef {
                oracle_id: "creator".to_string(),
                face_name: "Creator".to_string(),
            });
        for card in [2, 3] {
            let bound = new_object(&mut state, card, Zone::Battlefield);
            let ability = ResolvedAbility::new(
                Effect::CreateDelayedTrigger {
                    condition: DelayedTriggerCondition::WhenLeavesPlayFiltered {
                        filter: TargetFilter::ParentTarget,
                        lifetime: DelayedTriggerLifetime::Persistent,
                    },
                    effect: Box::new(AbilityDefinition::new(
                        AbilityKind::Spell,
                        Effect::Draw {
                            count: QuantityExpr::Fixed { value: 1 },
                            target: TargetFilter::Controller,
                        },
                    )),
                    uses_tracked_set: false,
                },
                vec![crate::types::ability::TargetRef::Object(bound)],
                source,
                PlayerId(0),
            );
            resolve(&mut state, &ability, &mut Vec::new()).expect("resolution must not error");
        }
        let [first, second] = &state.delayed_triggers[..] else {
            panic!(
                "reach: both resolutions install: {:?}",
                state.delayed_triggers.len()
            );
        };
        assert_ne!(
            first.condition, second.condition,
            "reach: each installed condition is bound to its own object"
        );
        assert!(first.ability.delayed_origin.is_some());
        assert_eq!(first.ability.delayed_origin, second.ability.delayed_origin);
    }

    /// CR 603.7a: an installer that builds its delayed ability directly is identified by it too.
    #[test]
    fn install_stamps_the_origin_of_an_unstamped_delayed_ability() {
        let mut state = GameState::new_two_player(42);
        let source = crate::game::zones::create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Creator".to_string(),
            Zone::Battlefield,
        );
        let creator = crate::types::card::PrintedCardRef {
            oracle_id: "creator".to_string(),
            face_name: "Creator".to_string(),
        };
        state.objects.get_mut(&source).unwrap().base_printed_ref = Some(creator.clone());
        let condition = DelayedTriggerCondition::AtNextPhase { phase: Phase::End };
        let effect = Effect::Draw {
            count: QuantityExpr::Fixed { value: 1 },
            target: TargetFilter::Controller,
        };
        crate::game::triggers::install_delayed_trigger(
            &mut state,
            DelayedTrigger::new(
                condition.clone(),
                Box::new(ResolvedAbility::new(
                    effect.clone(),
                    vec![],
                    source,
                    PlayerId(0),
                )),
                PlayerId(0),
                source,
                true,
            ),
            &mut Vec::new(),
        );
        assert_eq!(
            state.delayed_triggers[0].ability.delayed_origin,
            Some(Box::new(crate::types::ability::DelayedAbilityOrigin {
                creator,
                condition,
                effect,
            }))
        );
    }

    /// CR 603.7 + CR 608.2c: the install boundary drops any "this way" player-action
    /// snapshot a caller cloned from the creating resolution, so a parent's search cannot
    /// satisfy a guard in the delayed body.
    #[test]
    fn install_clears_the_creating_resolutions_search_record() {
        use crate::types::events::PlayerActionKind;
        let mut state = GameState::new_two_player(42);
        let source = crate::game::zones::create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Creator".to_string(),
            Zone::Battlefield,
        );
        state.objects.get_mut(&source).unwrap().base_printed_ref =
            Some(crate::types::card::PrintedCardRef {
                oracle_id: "creator".to_string(),
                face_name: "Creator".to_string(),
            });
        let mut ability = ResolvedAbility::new(
            Effect::Draw {
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Controller,
            },
            vec![],
            source,
            PlayerId(0),
        );
        ability.record_performed_actions_this_way_recursive(&[(
            PlayerId(0),
            PlayerActionKind::SearchedLibrary,
        )]);
        assert!(
            !ability.context.performed_actions_this_way.is_empty(),
            "reach: the seeded creating-resolution record must be present before install"
        );

        crate::game::triggers::install_delayed_trigger(
            &mut state,
            DelayedTrigger::new(
                DelayedTriggerCondition::AtNextPhase { phase: Phase::End },
                Box::new(ability),
                PlayerId(0),
                source,
                true,
            ),
            &mut Vec::new(),
        );

        assert!(
            state.delayed_triggers[0]
                .ability
                .context
                .performed_actions_this_way
                .is_empty(),
            "a delayed ability must not inherit the creating resolution's search record"
        );
    }

    /// CR 400.7: the successor verdict is about `ability.source_id`, so it may
    /// not move a capture of a different object. A forwarded `CreateBoon` child
    /// can carry a rebound `source_id` (here `moved`) while its delayed source
    /// is still the trigger source (`trigger_source`); that capture must stay
    /// the incarnation that triggered even though `moved` reads as current.
    #[test]
    fn a_successor_verdict_for_another_object_keeps_the_original_capture() {
        let mut state = GameState::new_two_player(42);
        let trigger_source = crate::game::zones::create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Trigger Source".to_string(),
            Zone::Battlefield,
        );
        let moved = crate::game::zones::create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Moved".to_string(),
            Zone::Battlefield,
        );
        let capture = crate::game::triggers::trigger_source_context_for_latch(
            &state,
            &state.objects[&trigger_source],
        );
        crate::game::zones::move_to_zone(
            &mut state,
            trigger_source,
            Zone::Graveyard,
            &mut Vec::new(),
        );
        let captured_incarnation = capture.identity.reference.incarnation;
        state.objects.get_mut(&moved).unwrap().incarnation = captured_incarnation;
        assert_ne!(
            state.objects[&trigger_source].incarnation, captured_incarnation,
            "the trigger source is a new object after its move"
        );
        let mut ability = ResolvedAbility::new(
            Effect::Draw {
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Controller,
            },
            vec![],
            moved,
            PlayerId(0),
        );
        ability.trigger_source = Some(capture.clone());
        assert!(
            ability.finds_source_successor(&state),
            "reach guard: the verdict about `moved` says it is current"
        );

        let context = delayed_source_context(&state, &ability, trigger_source)
            .expect("the ability carries a source capture");

        assert_eq!(context.identity.reference.object_id, trigger_source);
        assert_eq!(context.identity.expected_zone, Zone::Battlefield);
        assert_eq!(context.identity.reference.incarnation, captured_incarnation);
    }

    /// V15 — CR 701.17c: a delayed trigger snapshotting a mill's
    /// `TriggeringSource` asks where the card is, and the answer is "the zone it
    /// moved to from the library". The match ends in `_ => None`, so the compiler
    /// never asks for this arm and a mill would abstain.
    #[test]
    fn triggering_source_destination_zone_answers_for_a_milled_event() {
        let mut state = GameState::new_two_player(42);

        state.current_trigger_event = Some(GameEvent::Milled {
            player_id: PlayerId(1),
            object_id: ObjectId(7),
            to: Zone::Exile,
        });
        assert_eq!(
            triggering_source_destination_zone(&state),
            Some(Zone::Exile)
        );

        // Live control: the zone-change event this arm sits beside still answers,
        // and an event with no zone still abstains — so a blanket `Some` fails.
        state.current_trigger_event = Some(GameEvent::ZoneChanged {
            object_id: ObjectId(7),
            from: Some(Zone::Library),
            to: Zone::Graveyard,
            record: Box::new(crate::types::game_state::ZoneChangeRecord::test_minimal(
                ObjectId(7),
                Some(Zone::Library),
                Zone::Graveyard,
            )),
        });
        assert_eq!(
            triggering_source_destination_zone(&state),
            Some(Zone::Graveyard)
        );

        state.current_trigger_event = Some(GameEvent::PermanentTapped {
            object_id: ObjectId(7),
            player: None,
            caused_by: None,
            incarnation: None,
            origin: None,
        });
        assert_eq!(triggering_source_destination_zone(&state), None);
    }

    /// T5 (s25 site 1) — CR 603.7c + CR 608.2c: `concrete_parent_target_filter`
    /// binds a `ParentTargetSlot { index }` delayed-condition filter to the
    /// concrete parent object at that one declared slot (not the first). Pre-fix
    /// the `other => other` fall-through returned the abstract `ParentTargetSlot`
    /// unchanged (index dropped), so binding never happened — reverting the arm
    /// flips these assertions from `SpecificObject` back to `ParentTargetSlot`.
    #[test]
    fn concrete_parent_target_filter_binds_parent_target_slot_to_that_slot() {
        let parents = [
            TargetRef::Object(ObjectId(7)),
            TargetRef::Object(ObjectId(8)),
        ];
        assert_eq!(
            concrete_parent_target_filter(&TargetFilter::ParentTargetSlot { index: 1 }, &parents),
            TargetFilter::SpecificObject { id: ObjectId(8) },
        );
        assert_eq!(
            concrete_parent_target_filter(&TargetFilter::ParentTargetSlot { index: 0 }, &parents),
            TargetFilter::SpecificObject { id: ObjectId(7) },
        );
        // Out-of-range slot falls back to `Any`, matching the empty-slice case.
        assert_eq!(
            concrete_parent_target_filter(&TargetFilter::ParentTargetSlot { index: 5 }, &parents),
            TargetFilter::Any,
        );
    }

    /// Construct a synthetic GameObject with a known mana value and insert
    /// it into state.objects under the given ObjectId. Used by walker tests
    /// that need a stand-in for a countered spell.
    fn inject_spell_with_mana_value(state: &mut GameState, spell_id: ObjectId, mana_value: u32) {
        let mut obj = GameObject::new(
            spell_id,
            CardId(0),
            PlayerId(1),
            "Test Spell".to_string(),
            crate::types::zones::Zone::Graveyard,
        );
        obj.mana_cost = ManaCost::generic(mana_value);
        state.objects.insert(spell_id, obj);
    }

    /// Build an `Effect::Mana { Colorless { count } }` with all fields
    /// of the Mana variant populated. Used by walker tests to construct the
    /// inner effect of a delayed trigger.
    fn mana_colorless_effect(count: QuantityExpr) -> Effect {
        Effect::Mana {
            produced: ManaProduction::Colorless { count },
            restrictions: Vec::new(),
            grants: Vec::new(),
            expiry: None,
            target: None,
        }
    }

    fn mana_any_one_color_effect(count: QuantityExpr) -> Effect {
        Effect::Mana {
            produced: ManaProduction::AnyOneColor {
                count,
                color_options: crate::types::mana::ManaColor::ALL.to_vec(),
                contribution: Default::default(),
            },
            restrictions: Vec::new(),
            grants: Vec::new(),
            expiry: None,
            target: None,
        }
    }

    #[test]
    fn creates_delayed_trigger_on_state() {
        let mut state = GameState::new_two_player(42);
        let effect_def = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::Draw {
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Controller,
            },
        );
        let ability = ResolvedAbility::new(
            Effect::CreateDelayedTrigger {
                condition: DelayedTriggerCondition::AtNextPhase { phase: Phase::End },
                effect: Box::new(effect_def),
                uses_tracked_set: false,
            },
            vec![],
            ObjectId(5),
            PlayerId(0),
        );
        let mut events = Vec::new();

        let result = resolve(&mut state, &ability, &mut events);
        assert!(result.is_ok());
        assert_eq!(state.delayed_triggers.len(), 1);
        assert!(state.delayed_triggers[0].one_shot);
        assert_eq!(state.delayed_triggers[0].controller, PlayerId(0));
        assert_eq!(state.delayed_triggers[0].source_id, ObjectId(5));
        assert_eq!(
            state.delayed_triggers[0].condition,
            DelayedTriggerCondition::AtNextPhase { phase: Phase::End }
        );
    }

    #[test]
    fn only_phase_delayed_departures_stamp_creation_lookback() {
        let departure_event = crate::types::events::GameEvent::ZoneChanged {
            object_id: ObjectId(9),
            from: Some(Zone::Battlefield),
            to: Zone::Graveyard,
            record: Box::new(crate::types::game_state::ZoneChangeRecord::test_minimal(
                ObjectId(9),
                Some(Zone::Battlefield),
                Zone::Graveyard,
            )),
        };
        let non_departure_event = crate::types::events::GameEvent::CardsDrawn {
            player_id: PlayerId(0),
            count: 1,
            hand_slot: None,
        };

        let trigger = || Box::new(TriggerDefinition::new(TriggerMode::ChangesZone));
        let cases = [
            (
                DelayedTriggerCondition::WhenDies {
                    filter: TargetFilter::Any,
                    lifetime: DelayedTriggerLifetime::Persistent,
                },
                Some(departure_event.clone()),
                false,
                "WhenDies under a departure",
            ),
            (
                DelayedTriggerCondition::WhenNextEvent {
                    trigger: trigger(),
                    or_trigger: None,
                    lifetime: Default::default(),
                },
                Some(departure_event.clone()),
                false,
                "WhenNextEvent under a departure",
            ),
            (
                DelayedTriggerCondition::AtNextPhase { phase: Phase::End },
                Some(departure_event.clone()),
                true,
                "AtNextPhase under a departure",
            ),
            (
                DelayedTriggerCondition::AtNextPhase { phase: Phase::End },
                Some(non_departure_event),
                false,
                "AtNextPhase under a non-departure event",
            ),
        ];

        for (condition, current_event, should_stamp, label) in cases {
            let mut state = GameState::new_two_player(42);
            state.current_trigger_event = current_event;
            let effect_def = AbilityDefinition::new(
                AbilityKind::Spell,
                Effect::Draw {
                    count: QuantityExpr::Fixed { value: 1 },
                    target: TargetFilter::Controller,
                },
            );
            let ability = ResolvedAbility::new(
                Effect::CreateDelayedTrigger {
                    condition,
                    effect: Box::new(effect_def),
                    uses_tracked_set: false,
                },
                vec![],
                ObjectId(5),
                PlayerId(0),
            );
            let mut events = Vec::new();

            resolve(&mut state, &ability, &mut events).expect("CreateDelayedTrigger resolves");

            assert_eq!(
                state.delayed_triggers[0]
                    .ability
                    .context
                    .creation_lookback_event
                    .is_some(),
                should_stamp,
                "{label}"
            );
        }
    }

    #[test]
    fn only_phase_delayed_conditions_use_creation_time_provenance() {
        let trigger = || Box::new(TriggerDefinition::new(TriggerMode::Taps));
        assert!(DelayedTriggerCondition::AtNextPhase { phase: Phase::End }
            .uses_creation_time_provenance());
        assert!(DelayedTriggerCondition::AtNextPhaseForPlayer {
            phase: Phase::End,
            player: PlayerId(0),
            gate: Default::default(),
            binding: Default::default(),
        }
        .uses_creation_time_provenance());
        assert!(DelayedTriggerCondition::AtBeginningOfAddedPhase {
            phase: Phase::BeginCombat,
            entry: Some(ExtraPhaseId(1)),
        }
        .uses_creation_time_provenance());
        for condition in [
            DelayedTriggerCondition::WhenLeavesPlay {
                object_id: ObjectId(1),
            },
            DelayedTriggerCondition::WhenDies {
                filter: TargetFilter::Any,
                lifetime: DelayedTriggerLifetime::Persistent,
            },
            DelayedTriggerCondition::WhenLeavesPlayFiltered {
                filter: TargetFilter::Any,
                lifetime: DelayedTriggerLifetime::Persistent,
            },
            DelayedTriggerCondition::WhenEntersBattlefield {
                filter: TargetFilter::Any,
                lifetime: DelayedTriggerLifetime::Persistent,
            },
            DelayedTriggerCondition::WhenDiesOrExiled {
                filter: TargetFilter::Any,
                lifetime: DelayedTriggerLifetime::Persistent,
            },
            DelayedTriggerCondition::WhenNextEvent {
                trigger: trigger(),
                or_trigger: Some(trigger()),
                lifetime: Default::default(),
            },
            DelayedTriggerCondition::WheneverEvent {
                trigger: trigger(),
                expiry: Default::default(),
            },
        ] {
            assert!(!condition.uses_creation_time_provenance());
        }
    }

    /// "At the beginning of that combat, draw a card" as the sibling of `add`,
    /// the way the parser chains World at War's and Moraug's two sentences.
    fn add_then_that_combat(add: Effect, controller: PlayerId) -> ResolvedAbility {
        ResolvedAbility::new(add, vec![], ObjectId(100), controller)
            .sub_ability(that_combat_draw(controller))
    }

    /// A lone anaphoric "at the beginning of that combat, draw a card".
    fn that_combat_draw(controller: PlayerId) -> ResolvedAbility {
        ResolvedAbility::new(
            Effect::CreateDelayedTrigger {
                condition: DelayedTriggerCondition::AtBeginningOfAddedPhase {
                    phase: Phase::BeginCombat,
                    entry: None,
                },
                effect: Box::new(AbilityDefinition::new(
                    AbilityKind::Spell,
                    Effect::Draw {
                        count: QuantityExpr::Fixed { value: 1 },
                        target: TargetFilter::Controller,
                    },
                )),
                uses_tracked_set: false,
            },
            vec![],
            ObjectId(100),
            controller,
        )
    }

    fn add_combat(recipient: ExtraPhaseRecipient, after: ExtraPhaseAnchor, count: i32) -> Effect {
        Effect::AdditionalPhase {
            recipient,
            segment: TurnSegment::Phase(PhaseGroup::Combat),
            after,
            followed_by: vec![],
            count: QuantityExpr::Fixed { value: count },
            attacker_restriction: None,
        }
    }

    fn resolved_create_delayed(events: &[GameEvent]) -> bool {
        events.iter().any(|event| {
            matches!(
                event,
                GameEvent::EffectResolved {
                    kind: EffectKind::CreateDelayedTrigger,
                    ..
                }
            )
        })
    }

    /// Player 0's precombat main phase, the phase Moraug's landfall and World
    /// at War resolve in.
    fn precombat_main() -> GameState {
        let mut state = GameState::new_two_player(42);
        state.phase = Phase::PreCombatMain;
        state.steps_started_this_turn.record(Phase::PreCombatMain);
        state
    }

    /// R-U7a. CR 603.7a + CR 500.8: the delayed trigger is bound, at its
    /// creation, to the combat the preceding instruction of the same resolution
    /// added, by that entry's id.
    ///
    /// DISCRIMINATION: drop the binder and the trigger keeps `entry: None`.
    #[test]
    fn that_combat_binds_to_the_combat_added_by_the_same_resolution() {
        let mut state = precombat_main();
        let chain = add_then_that_combat(
            add_combat(
                ExtraPhaseRecipient::NoPlayer,
                ExtraPhaseAnchor::ThisPhase { named: None },
                1,
            ),
            PlayerId(0),
        );
        let mut events = Vec::new();
        crate::game::effects::resolve_ability_chain(&mut state, &chain, &mut events, 0)
            .expect("the chain resolves");

        assert_eq!(state.extra_phases.len(), 1, "reach: one combat was added");
        assert_eq!(
            state.delayed_triggers.len(),
            1,
            "reach: exactly one delayed trigger was installed"
        );
        assert_eq!(
            state.delayed_triggers[0].condition,
            DelayedTriggerCondition::AtBeginningOfAddedPhase {
                phase: Phase::BeginCombat,
                entry: Some(state.extra_phases[0].id),
            }
        );
    }

    /// "Take N extra turns after this one. At the beginning of that turn's end
    /// step, draw a card" as the parser chains Final Fortune's two sentences.
    fn grant_then_that_turns_end_step(count: i32, controller: PlayerId) -> ResolvedAbility {
        ResolvedAbility::new(
            Effect::ExtraTurn {
                target: TargetFilter::Controller,
                count: QuantityExpr::Fixed { value: count },
            },
            vec![],
            ObjectId(100),
            controller,
        )
        .sub_ability(ResolvedAbility::new(
            Effect::CreateDelayedTrigger {
                condition: DelayedTriggerCondition::AtBeginningOfGrantedTurn {
                    phase: Phase::End,
                    turn: None,
                },
                effect: Box::new(AbilityDefinition::new(
                    AbilityKind::Spell,
                    Effect::Draw {
                        count: QuantityExpr::Fixed { value: 1 },
                        target: TargetFilter::Controller,
                    },
                )),
                uses_tracked_set: false,
            },
            vec![],
            ObjectId(100),
            controller,
        ))
    }

    /// CR 603.7a + CR 500.7: "that turn" binds to the id of the single turn the
    /// preceding instruction granted; with no turn granted (a count of zero,
    /// CR 107.1b) it names nothing and no delayed trigger is created; two turns
    /// granted are not a reading of the singular anaphor either.
    ///
    /// DISCRIMINATION: bind to `first()` or leave `None` and install, and the
    /// zero and two cases install a trigger.
    #[test]
    fn that_turn_binds_only_to_exactly_one_granted_turn() {
        let mut state = precombat_main();
        let mut events = Vec::new();
        crate::game::effects::resolve_ability_chain(
            &mut state,
            &grant_then_that_turns_end_step(1, PlayerId(0)),
            &mut events,
            0,
        )
        .expect("the chain resolves");
        assert_eq!(state.extra_turns.len(), 1, "reach: one turn was granted");
        assert_eq!(
            state.delayed_triggers[0].condition,
            DelayedTriggerCondition::AtBeginningOfGrantedTurn {
                phase: Phase::End,
                turn: Some(state.extra_turns[0].id),
            }
        );

        for count in [0, 2] {
            let mut state = precombat_main();
            let mut events = Vec::new();
            crate::game::effects::resolve_ability_chain(
                &mut state,
                &grant_then_that_turns_end_step(count, PlayerId(0)),
                &mut events,
                0,
            )
            .expect("the chain resolves");
            assert_eq!(state.extra_turns.len(), count as usize, "reach: {count}");
            assert!(
                state.delayed_triggers.is_empty(),
                "{count} granted turns leave no single antecedent"
            );
            assert!(resolved_create_delayed(&events));
        }
    }

    /// R-U7b. CR 603.7a: when the preceding instruction added no phase, "that
    /// combat" names nothing and no delayed trigger is created. Three ways to add
    /// nothing, each a production refusal in `additional_phase::resolve`, plus
    /// two phases added, which the singular anaphor does not name.
    ///
    /// DISCRIMINATION: bind to `last_added_phase_ids.first()` (or leave `None`
    /// and install) and every case installs a trigger.
    #[test]
    fn that_combat_creates_nothing_unless_exactly_one_phase_was_added() {
        // CR 505.1b: World at War resolving in the second main phase, after the
        // first postcombat main phase has already ended.
        let mut late = GameState::new_two_player(42);
        late.phase = Phase::PostCombatMain;
        late.steps_started_this_turn.record(Phase::PostCombatMain);
        late.steps_started_this_turn.record(Phase::PostCombatMain);
        // CR 500.10a: a combat "you get" on an opponent's turn is not added.
        let mut opponents_turn = precombat_main();
        opponents_turn.active_player = PlayerId(1);
        let cases = [
            (
                "first-of-turn phase already ended",
                late,
                add_combat(
                    ExtraPhaseRecipient::Controller,
                    ExtraPhaseAnchor::FirstOfTurn(PhaseGroup::PostcombatMain),
                    1,
                ),
            ),
            (
                "granted phase on an opponent's turn",
                opponents_turn,
                add_combat(
                    ExtraPhaseRecipient::Controller,
                    ExtraPhaseAnchor::ThisPhase { named: None },
                    1,
                ),
            ),
            (
                "this main phase outside a main phase",
                {
                    let mut state = GameState::new_two_player(42);
                    state.phase = Phase::Upkeep;
                    state
                },
                add_combat(
                    ExtraPhaseRecipient::NoPlayer,
                    ExtraPhaseAnchor::this_main_phase(),
                    1,
                ),
            ),
            (
                "two combats added",
                precombat_main(),
                add_combat(
                    ExtraPhaseRecipient::NoPlayer,
                    ExtraPhaseAnchor::ThisPhase { named: None },
                    2,
                ),
            ),
        ];
        for (label, mut state, add) in cases {
            let mut events = Vec::new();
            crate::game::effects::resolve_ability_chain(
                &mut state,
                &add_then_that_combat(add, PlayerId(0)),
                &mut events,
                0,
            )
            .expect("the chain resolves");
            assert!(
                resolved_create_delayed(&events),
                "{label}: reach: the delayed-trigger resolver ran"
            );
            assert!(
                state.delayed_triggers.is_empty(),
                "{label}: no delayed trigger is created"
            );
        }
    }

    /// R-U7c. CR 603.7a + CR 608.2c: "that combat" reads only what the current
    /// resolution added. A combat an earlier resolution added, or an earlier
    /// instruction of this resolution added before a later one added nothing, is
    /// not "that combat".
    ///
    /// DISCRIMINATION: drop the depth-0 clear in `resolve_ability_chain` and the
    /// first case installs a trigger; drop the clear at the top of
    /// `additional_phase::resolve` and the second does.
    #[test]
    fn that_combat_does_not_read_a_stale_publish() {
        // Across resolutions: one chain adds a combat, a later one says "that combat".
        let mut state = precombat_main();
        let mut events = Vec::new();
        crate::game::effects::resolve_ability_chain(
            &mut state,
            &ResolvedAbility::new(
                add_combat(
                    ExtraPhaseRecipient::NoPlayer,
                    ExtraPhaseAnchor::ThisPhase { named: None },
                    1,
                ),
                vec![],
                ObjectId(100),
                PlayerId(0),
            ),
            &mut events,
            0,
        )
        .expect("the first chain resolves");
        assert_ne!(
            state.extra_phases.first().map(|entry| entry.id),
            None,
            "reach: the first chain added a combat"
        );
        crate::game::effects::resolve_ability_chain(
            &mut state,
            &that_combat_draw(PlayerId(0)),
            &mut events,
            0,
        )
        .expect("the second chain resolves");
        assert!(resolved_create_delayed(&events), "reach: the binder ran");
        assert!(
            state.delayed_triggers.is_empty(),
            "a combat another resolution added is not \"that combat\""
        );

        // Within one resolution: a combat is added, then a second instruction adds
        // none (a count of zero, as Obeka's "that many" can resolve to), then
        // "that combat".
        let mut state = precombat_main();
        let mut events = Vec::new();
        let chain = ResolvedAbility::new(
            add_combat(
                ExtraPhaseRecipient::NoPlayer,
                ExtraPhaseAnchor::ThisPhase { named: None },
                1,
            ),
            vec![],
            ObjectId(100),
            PlayerId(0),
        )
        .sub_ability(
            ResolvedAbility::new(
                add_combat(
                    ExtraPhaseRecipient::NoPlayer,
                    ExtraPhaseAnchor::ThisPhase { named: None },
                    0,
                ),
                vec![],
                ObjectId(100),
                PlayerId(0),
            )
            .sub_ability(that_combat_draw(PlayerId(0))),
        );
        crate::game::effects::resolve_ability_chain(&mut state, &chain, &mut events, 0)
            .expect("the chain resolves");
        assert_eq!(
            state.extra_phases.len(),
            1,
            "reach: the first instruction added a combat"
        );
        assert!(resolved_create_delayed(&events), "reach: the binder ran");
        assert!(
            state.delayed_triggers.is_empty(),
            "\"that combat\" follows the instruction that added nothing"
        );
    }

    /// CR 603.7c + CR 608.2k: an event-delayed TriggeringSource reads the
    /// event that fires it, rather than retaining the unrelated creation event.
    #[test]
    fn when_next_event_uses_firing_event_triggering_source() {
        let mut state = GameState::new_two_player(42);
        let source = crate::game::zones::create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Delayed source".to_string(),
            Zone::Battlefield,
        );
        let creation_subject = crate::game::zones::create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Creation subject".to_string(),
            Zone::Graveyard,
        );
        let firing_subject = crate::game::zones::create_object(
            &mut state,
            CardId(3),
            PlayerId(0),
            "Firing subject".to_string(),
            Zone::Battlefield,
        );
        state.current_trigger_event = Some(GameEvent::ZoneChanged {
            object_id: creation_subject,
            from: Some(Zone::Battlefield),
            to: Zone::Graveyard,
            record: Box::new(crate::types::game_state::ZoneChangeRecord::test_minimal(
                creation_subject,
                Some(Zone::Battlefield),
                Zone::Graveyard,
            )),
        });

        let mut trigger = TriggerDefinition::new(TriggerMode::ChangesZone);
        trigger.origin = Some(Zone::Battlefield);
        trigger.destination = Some(Zone::Graveyard);
        let effect = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::ChangeZone {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                origin: None,
                destination: Zone::Battlefield,
                target: TargetFilter::TriggeringSource,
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
        );
        let ability = ResolvedAbility::new(
            Effect::CreateDelayedTrigger {
                condition: DelayedTriggerCondition::WhenNextEvent {
                    trigger: Box::new(trigger),
                    or_trigger: None,
                    lifetime: Default::default(),
                },
                effect: Box::new(effect),
                uses_tracked_set: false,
            },
            vec![],
            source,
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).expect("install delayed trigger");

        match &state.delayed_triggers[0].ability.effect {
            Effect::ChangeZone { origin, target, .. } => {
                assert_eq!(
                    *origin, None,
                    "event-delayed origin is not creation-stamped"
                );
                assert_eq!(*target, TargetFilter::TriggeringSource);
            }
            other => panic!("expected ChangeZone, got {other:?}"),
        }
        assert!(
            state.delayed_triggers[0].ability.targets.is_empty(),
            "event-delayed TriggeringSource must not snapshot the creation subject"
        );

        crate::game::zones::move_to_zone(&mut state, firing_subject, Zone::Graveyard, &mut events);
        crate::game::triggers::check_delayed_triggers(&mut state, &events);
        crate::game::stack::resolve_top(&mut state, &mut events);

        assert_eq!(
            state.objects[&creation_subject].zone,
            Zone::Graveyard,
            "the creation event's subject must remain untouched"
        );
        assert_eq!(
            state.objects[&firing_subject].zone,
            Zone::Battlefield,
            "the firing event's subject must be returned"
        );
    }

    /// Synthetic carrier-contract boundary, not a cast test: no selected class
    /// card announces the same object in two separate target words. CR 601.2c
    /// permits that shape, but forbids repeating a target within one word.
    /// Nearest printed card, Triton Tactics: "Up to two target creatures each
    /// get +0/+3 until end of turn. Untap those creatures. At this turn's next
    /// end of combat, tap each creature that was blocked by one of those
    /// creatures this turn and it doesn't untap during its controller's next
    /// untap step." CR 608.2b requires every announcement to be unavailable.
    #[test]
    fn creation_illegal_referents_requires_every_announcing_slot_to_be_unavailable() {
        use crate::types::game_state::{StackEntry, StackEntryKind};
        use crate::types::identifiers::ObjectIncarnationRef;
        let mut base = GameState::new_two_player(42);
        let id = ObjectId(10);
        let source = ObjectId(900);
        let mut object = GameObject::new(
            id,
            CardId(1),
            PlayerId(0),
            "Referent".into(),
            Zone::Battlefield,
        );
        object.incarnation = 7;
        base.objects.insert(id, object);
        let pin = ObjectIncarnationRef::from_object(&base.objects[&id]);
        let body = ResolvedAbility::new(
            Effect::Draw {
                count: QuantityExpr::Fixed { value: 0 },
                target: TargetFilter::Controller,
            },
            vec![],
            source,
            PlayerId(0),
        );
        let mut root = ResolvedAbility::new(
            Effect::TargetOnly {
                target: TargetFilter::Typed(TypedFilter::creature()),
            },
            vec![TargetRef::Object(id)],
            source,
            PlayerId(0),
        );
        let mut second = root.clone();
        crate::game::ability_utils::record_root_target_slots(&mut root);
        crate::game::ability_utils::record_root_target_slots(&mut second);
        second.sub_ability = Some(Box::new(body.clone()));
        root.sub_ability = Some(Box::new(second));
        root.capture_target_incarnations_recursive(&base);
        let snapshot = vec![TargetRef::Object(id)];
        for (illegal, unjudged, expected) in [
            (vec![0], vec![], vec![]),
            (vec![1], vec![], vec![]),
            (vec![0, 1], vec![], vec![pin]),
            (vec![0], vec![1], vec![pin]),
        ] {
            let mut state = base.clone();
            let mut carrier = root.clone();
            carrier.illegal_target_slots = illegal.clone();
            carrier.unjudged_target_slots = unjudged.clone();
            crate::game::stack::begin_resolving_stack_entry(
                &mut state,
                StackEntry {
                    id: source,
                    source_id: source,
                    controller: PlayerId(0),
                    kind: StackEntryKind::ActivatedAbility {
                        source_id: source,
                        ability: Box::new(carrier.clone()),
                    },
                },
                None,
            )
            .unwrap();
            assert!(crate::game::targeting::resolves_on_stack(&state, &body));
            let installed = crate::game::targeting::resolving_root_ability(&state, &body);
            assert_eq!(installed, &carrier);
            assert_eq!(installed.source_id, body.source_id);
            let entries = crate::game::ability_utils::declared_target_entries_in_chain(installed);
            assert_eq!(
                entries
                    .iter()
                    .enumerate()
                    .map(|(slot, entry)| (slot, entry.target.clone(), entry.pin))
                    .collect::<Vec<_>>(),
                vec![
                    (0, TargetRef::Object(id), Some(pin)),
                    (1, TargetRef::Object(id), Some(pin))
                ]
            );
            assert_eq!(installed.illegal_target_slots, illegal);
            assert_eq!(installed.unjudged_target_slots, unjudged);
            assert_eq!(snapshot, vec![TargetRef::Object(id)]);
            assert_eq!(ObjectIncarnationRef::from_object(&state.objects[&id]), pin);
            assert_eq!(
                creation_illegal_referents(&state, &body, &snapshot, &[]),
                expected
            );
        }
        assert!(!crate::game::targeting::resolves_on_stack(&base, &body));
        assert_eq!(
            creation_illegal_referents(&base, &body, &snapshot, &[]),
            Vec::<ObjectIncarnationRef>::new()
        );
    }

    /// Typed infrastructure composition at the actual delayed creator, not
    /// printed-card support. Triton Tactics' full Oracle is quoted above; its
    /// parser consumer remains fail-closed until phase 2. CR 608.2b + CR 603.7c:
    /// unavailable members keep snapshot positions and pins, with a separate
    /// creation-legality record. No delayed result/context is preset here.
    #[test]
    fn mass_tap_history_creation_keeps_snapshot_order_and_legality() {
        use crate::types::ability::{
            BlockPairDirection, CombatHistoryScope, CombatRelation, CombatRelationSubject,
            EffectScope, FilterProp, TapStateChange,
        };
        use crate::types::game_state::{StackEntry, StackEntryKind};
        use crate::types::identifiers::ObjectIncarnationRef;
        let mut base = GameState::new_two_player(42);
        let source = ObjectId(900);
        let (a, b) = (ObjectId(10), ObjectId(11));
        for (id, incarnation) in [(a, 7), (b, 11)] {
            let mut object = GameObject::new(
                id,
                CardId(1),
                PlayerId(0),
                "Referent".into(),
                Zone::Battlefield,
            );
            object.incarnation = incarnation;
            base.objects.insert(id, object);
        }
        let pins = vec![
            ObjectIncarnationRef::from_object(&base.objects[&a]),
            ObjectIncarnationRef::from_object(&base.objects[&b]),
        ];
        let targets = vec![TargetRef::Object(a), TargetRef::Object(b)];
        let payload = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::SetTapState {
                scope: EffectScope::All,
                state: TapStateChange::Tap,
                target: TargetFilter::Typed(TypedFilter::creature().properties(vec![
                    FilterProp::CombatRelation {
                        relation: CombatRelation::BlockPairing {
                            direction: BlockPairDirection::SubjectIsBlocker,
                            scope: Some(CombatHistoryScope::ThisTurn),
                        },
                        subject: CombatRelationSubject::AnaphoricTarget,
                    },
                ])),
            },
        );
        let body = ResolvedAbility::new(
            Effect::CreateDelayedTrigger {
                condition: DelayedTriggerCondition::WhenNextEvent {
                    trigger: Box::new(
                        TriggerDefinition::new(TriggerMode::Phase).phase(Phase::EndCombat),
                    ),
                    or_trigger: None,
                    lifetime: crate::types::ability::DelayedTriggerLifetime::ThisTurn,
                },
                effect: Box::new(payload),
                uses_tracked_set: false,
            },
            vec![],
            source,
            PlayerId(0),
        );
        let mut root = ResolvedAbility::new(
            Effect::TargetOnly {
                target: TargetFilter::Typed(TypedFilter::creature()),
            },
            vec![TargetRef::Object(a)],
            source,
            PlayerId(0),
        );
        let mut second = ResolvedAbility::new(
            Effect::TargetOnly {
                target: TargetFilter::Typed(TypedFilter::creature()),
            },
            vec![TargetRef::Object(b)],
            source,
            PlayerId(0),
        );
        crate::game::ability_utils::record_root_target_slots(&mut root);
        crate::game::ability_utils::record_root_target_slots(&mut second);
        second.sub_ability = Some(Box::new(body.clone()));
        root.sub_ability = Some(Box::new(second));
        root.capture_target_incarnations_recursive(&base);
        for (illegal, expected) in [(vec![1], vec![pins[1]]), (vec![], vec![])] {
            let mut state = base.clone();
            let mut carrier = root.clone();
            carrier.illegal_target_slots = illegal.clone();
            crate::game::stack::begin_resolving_stack_entry(
                &mut state,
                StackEntry {
                    id: source,
                    source_id: source,
                    controller: PlayerId(0),
                    kind: StackEntryKind::ActivatedAbility {
                        source_id: source,
                        ability: Box::new(carrier.clone()),
                    },
                },
                None,
            )
            .unwrap();
            assert!(crate::game::targeting::resolves_on_stack(&state, &body));
            let installed = crate::game::targeting::resolving_root_ability(&state, &body);
            assert_eq!(installed, &carrier);
            assert_eq!(installed.illegal_target_slots, illegal);
            assert_eq!(installed.unjudged_target_slots, Vec::<usize>::new());
            let entries = crate::game::ability_utils::declared_target_entries_in_chain(installed);
            assert_eq!(
                entries
                    .iter()
                    .enumerate()
                    .map(|(slot, entry)| (slot, entry.target.clone(), entry.pin))
                    .collect::<Vec<_>>(),
                vec![
                    (0, TargetRef::Object(a), Some(pins[0])),
                    (1, TargetRef::Object(b), Some(pins[1]))
                ]
            );
            assert_eq!(parent_target_snapshot(&state, &body), targets);
            let mut events = vec![];
            resolve(&mut state, &body, &mut events).expect("create mass history delayed ability");
            assert_eq!(state.delayed_triggers.len(), 1);
            let delayed = &state.delayed_triggers[0].ability;
            assert_eq!(delayed.targets, targets);
            assert_eq!(delayed.target_incarnations, pins);
            assert_eq!(delayed.context.creation_illegal_referents, expected);
        }
    }

    /// CR 603.7c + CR 608.2c: the `parent_target_snapshot` path freezes a
    /// MULTI-target parent selection into the delayed ability at creation, exactly
    /// as it does for The Pandorica's single target. This is the building-block
    /// proof that The Doctor's Childhood Barn's per-opponent "choose up to one
    /// target nonland permanent that opponent controls … those permanents phase
    /// in" delayed trigger captures every chosen permanent (not just the first).
    /// The intervening player ref is harmlessly carried and later filtered out by
    /// `collect_phase_in_targets` at fire time.
    #[test]
    fn parent_target_snapshot_freezes_all_multi_targets_for_delayed_phase_in() {
        let mut state = GameState::new_two_player(42);
        let obj_a = ObjectId(10);
        let obj_b = ObjectId(11);

        let inner = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::PhaseIn {
                target: TargetFilter::ParentTarget,
                scope: crate::types::ability::EffectScope::Single,
            },
        );
        let ability = ResolvedAbility::new(
            Effect::CreateDelayedTrigger {
                condition: DelayedTriggerCondition::WhenNextEvent {
                    trigger: Box::new(TriggerDefinition::new(TriggerMode::Planeswalked {
                        role: PlaneswalkRole::Any,
                    })),
                    or_trigger: None,
                    lifetime: crate::types::ability::DelayedTriggerLifetime::Persistent,
                },
                effect: Box::new(inner),
                uses_tracked_set: false,
            },
            vec![
                TargetRef::Object(obj_a),
                TargetRef::Player(PlayerId(1)),
                TargetRef::Object(obj_b),
            ],
            ObjectId(5),
            PlayerId(0),
        );

        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        assert_eq!(state.delayed_triggers.len(), 1);
        let snapshot = &state.delayed_triggers[0].ability.targets;
        assert!(
            snapshot.contains(&TargetRef::Object(obj_a)),
            "first chosen permanent must be snapshotted, got {snapshot:?}"
        );
        assert!(
            snapshot.contains(&TargetRef::Object(obj_b)),
            "second chosen permanent must ALSO be snapshotted (multi-target), got {snapshot:?}"
        );
        // Persistent lifetime survives across turns until the planeswalk fires.
        assert!(state.delayed_triggers[0].one_shot);
    }

    #[test]
    fn parent_target_snapshots_triggering_zone_change_object() {
        let mut state = GameState::new_two_player(42);
        let dead_creature = ObjectId(10);
        state.current_trigger_event = Some(GameEvent::ZoneChanged {
            object_id: dead_creature,
            from: Some(Zone::Battlefield),
            to: Zone::Graveyard,
            record: Box::new(crate::types::game_state::ZoneChangeRecord::test_minimal(
                dead_creature,
                Some(Zone::Battlefield),
                Zone::Graveyard,
            )),
        });

        let effect_def = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::ChangeZone {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                origin: Some(Zone::Graveyard),
                destination: Zone::Battlefield,
                target: TargetFilter::ParentTarget,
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
        );
        let ability = ResolvedAbility::new(
            Effect::CreateDelayedTrigger {
                condition: DelayedTriggerCondition::AtNextPhase { phase: Phase::End },
                effect: Box::new(effect_def),
                uses_tracked_set: false,
            },
            vec![],
            ObjectId(5),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        assert_eq!(
            state.delayed_triggers[0].ability.targets,
            vec![TargetRef::Object(dead_creature)]
        );
    }

    /// CR 603.7c + CR 509.1 + CR 608.2c: When a blocking creature's trigger creates
    /// a delayed trigger targeting `ParentTarget` ("destroy that creature at end of combat"),
    /// `parent_target_snapshot` must snapshot the blocked attacking creature, not the
    /// trigger source (the blocker itself).
    #[test]
    fn parent_target_snapshots_blocked_attacker_object() {
        let mut state = GameState::new_two_player(42);
        let blocker_asp = ObjectId(5);
        let attacking_bear = ObjectId(10);
        state.current_trigger_event = Some(GameEvent::BlockersDeclared {
            assignments: vec![(blocker_asp, attacking_bear)],
            blocker_incarnations: Vec::new(),
        });

        let effect_def = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::Destroy {
                target: TargetFilter::ParentTarget,
                cant_regenerate: false,
            },
        );
        let ability = ResolvedAbility::new(
            Effect::CreateDelayedTrigger {
                condition: DelayedTriggerCondition::AtNextPhase {
                    phase: Phase::EndCombat,
                },
                effect: Box::new(effect_def),
                uses_tracked_set: false,
            },
            vec![],
            blocker_asp,
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        assert_eq!(
            state.delayed_triggers[0].ability.targets,
            vec![TargetRef::Object(attacking_bear)]
        );
    }

    /// CR 603.7c: A delayed trigger whose inner effect targets the dying
    /// creature via TriggeringSource (the "it" anaphor — e.g. Grave Betrayal
    /// "return it to the battlefield") must snapshot the ZoneChanged source
    /// object into delayed_ability.targets at creation time.
    ///
    /// Without the fix, delayed_ability.targets = [] and at end-step firing
    /// the zone move silently skips (bugs #2883, #2886).
    #[test]
    fn triggering_source_snapshots_zone_change_object() {
        let mut state = GameState::new_two_player(42);
        let dying_creature = ObjectId(10);
        state.current_trigger_event = Some(GameEvent::ZoneChanged {
            object_id: dying_creature,
            from: Some(Zone::Battlefield),
            to: Zone::Graveyard,
            record: Box::new(crate::types::game_state::ZoneChangeRecord::test_minimal(
                dying_creature,
                Some(Zone::Battlefield),
                Zone::Graveyard,
            )),
        });

        let effect_def = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::ChangeZone {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                origin: Some(Zone::Graveyard),
                destination: Zone::Battlefield,
                target: TargetFilter::TriggeringSource,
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
        );
        let ability = ResolvedAbility::new(
            Effect::CreateDelayedTrigger {
                condition: DelayedTriggerCondition::AtNextPhase { phase: Phase::End },
                effect: Box::new(effect_def),
                uses_tracked_set: false,
            },
            vec![],
            ObjectId(5),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        assert_eq!(
            state.delayed_triggers[0].ability.targets,
            vec![TargetRef::Object(dying_creature)],
            "TriggeringSource delayed trigger must snapshot the dying creature; \
             if this fails, effect_refs_triggering_source gate is missing"
        );
    }

    /// CR 603.7c: TriggeringSource snapshot must read from the trigger event
    /// even when the parent ability has non-empty targets. This distinguishes
    /// TriggeringSource from ParentTarget, where ability.targets IS the snapshot.
    #[test]
    fn triggering_source_snapshot_ignores_parent_targets() {
        let mut state = GameState::new_two_player(42);
        let dying_creature = ObjectId(10);
        let other_target = ObjectId(20);
        state.current_trigger_event = Some(GameEvent::ZoneChanged {
            object_id: dying_creature,
            from: Some(Zone::Battlefield),
            to: Zone::Graveyard,
            record: Box::new(crate::types::game_state::ZoneChangeRecord::test_minimal(
                dying_creature,
                Some(Zone::Battlefield),
                Zone::Graveyard,
            )),
        });

        let effect_def = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::ChangeZone {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                origin: Some(Zone::Graveyard),
                destination: Zone::Battlefield,
                target: TargetFilter::TriggeringSource,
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
        );
        let ability = ResolvedAbility::new(
            Effect::CreateDelayedTrigger {
                condition: DelayedTriggerCondition::AtNextPhase { phase: Phase::End },
                effect: Box::new(effect_def),
                uses_tracked_set: false,
            },
            vec![TargetRef::Object(other_target)], // non-empty parent targets
            ObjectId(5),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        assert_eq!(
            state.delayed_triggers[0].ability.targets,
            vec![TargetRef::Object(dying_creature)],
            "TriggeringSource snapshot must read from ZoneChanged event, not parent's chosen targets"
        );
    }

    /// CR 603.7c + CR 608.2k: The snapshot gate must inspect the whole delayed
    /// ability chain, not only the first effect — a sub-ability that names the
    /// event subject must still be bound to it at creation time.
    ///
    /// The binding now lands on the clause that NAMES the anaphor rather than on
    /// the chain root. Previously the root snapshot answered the chain-wide
    /// question, so a root naming no event subject (here a plain `Draw`) had the
    /// descendant's referent stuffed into its own target slot and the descendant
    /// reached it by inheritance. That conflated two clauses' bindings and, for a
    /// root that legitimately owns a different referent (a `ParentTarget` return,
    /// a `TargetOnly` land choice), silently overwrote it.
    ///
    /// `bind_event_subject_nodes` now binds each naming clause directly, so this
    /// asserts the SUB carries the referent and the non-naming root is left
    /// alone. Detection is unchanged — that is what this test is named for — only
    /// the slot the referent lands in has moved, and moved to the more precise
    /// one.
    #[test]
    fn triggering_source_snapshot_detects_sub_ability_reference() {
        let mut state = GameState::new_two_player(42);
        let dying_creature = ObjectId(10);
        state.current_trigger_event = Some(GameEvent::ZoneChanged {
            object_id: dying_creature,
            from: Some(Zone::Battlefield),
            to: Zone::Graveyard,
            record: Box::new(crate::types::game_state::ZoneChangeRecord::test_minimal(
                dying_creature,
                Some(Zone::Battlefield),
                Zone::Graveyard,
            )),
        });

        let mut effect_def = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::Draw {
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Controller,
            },
        );
        effect_def.sub_ability = Some(Box::new(AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::ChangeZone {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                origin: Some(Zone::Graveyard),
                destination: Zone::Battlefield,
                target: TargetFilter::TriggeringSource,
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
        )));
        let ability = ResolvedAbility::new(
            Effect::CreateDelayedTrigger {
                condition: DelayedTriggerCondition::AtNextPhase { phase: Phase::End },
                effect: Box::new(effect_def),
                uses_tracked_set: false,
            },
            vec![],
            ObjectId(5),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        let delayed = &state.delayed_triggers[0].ability;
        assert_eq!(
            delayed
                .sub_ability
                .as_ref()
                .expect("the delayed chain must retain its sub-ability")
                .targets,
            vec![TargetRef::Object(dying_creature)],
            "the sub-ability that NAMES TriggeringSource must be bound to the \
             ZoneChanged event's object"
        );
        assert!(
            delayed.targets.is_empty(),
            "the root Draw names no event subject, so its target slot must be \
             left alone rather than receiving the descendant's referent; got {:?}",
            delayed.targets
        );
    }

    /// CR 603.7c + CR 400.7: when the delayed trigger snapshots a zone-change
    /// `TriggeringSource`, the stored zone move must also remember the event's
    /// destination as its expected origin. Otherwise an object that leaves that
    /// zone before the delayed trigger fires can be moved anyway.
    #[test]
    fn triggering_source_snapshot_stamps_event_destination_origin() {
        let mut state = GameState::new_two_player(42);
        let dying_creature = ObjectId(10);
        state.current_trigger_event = Some(GameEvent::ZoneChanged {
            object_id: dying_creature,
            from: Some(Zone::Battlefield),
            to: Zone::Graveyard,
            record: Box::new(crate::types::game_state::ZoneChangeRecord::test_minimal(
                dying_creature,
                Some(Zone::Battlefield),
                Zone::Graveyard,
            )),
        });

        let effect_def = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::ChangeZone {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                origin: None,
                destination: Zone::Battlefield,
                target: TargetFilter::TriggeringSource,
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
        );
        let ability = ResolvedAbility::new(
            Effect::CreateDelayedTrigger {
                condition: DelayedTriggerCondition::AtNextPhase { phase: Phase::End },
                effect: Box::new(effect_def),
                uses_tracked_set: false,
            },
            vec![],
            ObjectId(5),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        match &state.delayed_triggers[0].ability.effect {
            Effect::ChangeZone { origin, .. } => assert_eq!(*origin, Some(Zone::Graveyard)),
            other => panic!("expected ChangeZone, got {other:?}"),
        }
        assert_eq!(
            state.delayed_triggers[0].ability.targets,
            vec![TargetRef::Object(dying_creature)]
        );
    }

    #[test]
    fn whenever_event_parent_target_binds_to_specific_source() {
        let mut state = GameState::new_two_player(42);
        let target = ObjectId(10);

        let mut trigger = TriggerDefinition::new(TriggerMode::DamageDone);
        trigger.damage_kind = DamageKindFilter::CombatOnly;
        trigger.valid_source = Some(TargetFilter::ParentTarget);
        trigger.valid_target = Some(TargetFilter::Player);

        let effect_def = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::Draw {
                count: QuantityExpr::Ref {
                    qty: crate::types::ability::QuantityRef::EventContextAmount,
                },
                target: TargetFilter::Controller,
            },
        );
        let ability = ResolvedAbility::new(
            Effect::CreateDelayedTrigger {
                condition: DelayedTriggerCondition::WheneverEvent {
                    trigger: Box::new(trigger),
                    expiry: crate::types::ability::WheneverEventExpiry::EndOfTurn,
                },
                effect: Box::new(effect_def),
                uses_tracked_set: false,
            },
            vec![TargetRef::Object(target)],
            ObjectId(5),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        let DelayedTriggerCondition::WheneverEvent { trigger, .. } =
            &state.delayed_triggers[0].condition
        else {
            panic!(
                "expected WheneverEvent, got {:?}",
                state.delayed_triggers[0].condition
            );
        };
        assert_eq!(
            trigger.valid_source,
            Some(TargetFilter::SpecificObject { id: target })
        );
    }

    /// CR 601.2c + CR 608.2c: an anaphoric `ParentTarget` source whose parent set
    /// is EMPTY (an "up to N target" parent that chose zero — Kang Dynasty tapping
    /// no creatures) must NOT install the delayed trigger. Reverting the empty-set
    /// guard binds `valid_source` to `TargetFilter::Any` (over-fire on every
    /// source), which this test rejects.
    #[test]
    fn whenever_event_empty_parent_target_set_skips_install() {
        let mut state = GameState::new_two_player(42);

        let mut trigger = TriggerDefinition::new(TriggerMode::DamageDone);
        trigger.damage_kind = DamageKindFilter::CombatOnly;
        trigger.valid_source = Some(TargetFilter::ParentTarget);
        trigger.valid_target = Some(TargetFilter::Player);

        let effect_def = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::Draw {
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Controller,
            },
        );
        let ability = ResolvedAbility::new(
            Effect::CreateDelayedTrigger {
                condition: DelayedTriggerCondition::WheneverEvent {
                    trigger: Box::new(trigger),
                    expiry: crate::types::ability::WheneverEventExpiry::EndOfTurn,
                },
                effect: Box::new(effect_def),
                uses_tracked_set: false,
            },
            // Empty parent-target set — the "up to N target" parent chose zero.
            vec![],
            ObjectId(5),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        assert!(
            state.delayed_triggers.is_empty(),
            "an empty anaphoric ParentTarget source must not install a delayed trigger \
             (else it would bind to Any and over-fire)"
        );
    }

    /// Build a `WheneverEvent` delayed trigger whose `TriggerDefinition` is shaped
    /// by `set_slot`, resolve it with an EMPTY parent-target set, and assert it did
    /// NOT install. Shared by the `valid_card` / `valid_target` sibling fixtures.
    fn empty_parent_target_in_slot_skips_install(set_slot: impl FnOnce(&mut TriggerDefinition)) {
        let mut state = GameState::new_two_player(42);

        let mut trigger = TriggerDefinition::new(TriggerMode::DamageDone);
        trigger.damage_kind = DamageKindFilter::CombatOnly;
        set_slot(&mut trigger);

        let effect_def = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::Draw {
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Controller,
            },
        );
        let ability = ResolvedAbility::new(
            Effect::CreateDelayedTrigger {
                condition: DelayedTriggerCondition::WheneverEvent {
                    trigger: Box::new(trigger),
                    expiry: crate::types::ability::WheneverEventExpiry::EndOfTurn,
                },
                effect: Box::new(effect_def),
                uses_tracked_set: false,
            },
            // Empty parent-target set — the "up to N target" parent chose zero.
            vec![],
            ObjectId(5),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        assert!(
            state.delayed_triggers.is_empty(),
            "an empty anaphoric ParentTarget in ANY WheneverEvent slot, bare or nested, must \
             not install (the empty-parent bind rewrites it to Any, and the filter no longer \
             refers to the parent)"
        );
    }

    /// CR 601.2c + CR 608.2c (PR #6884 blocker 2): `bind_contextual_filter_to_condition`
    /// rewrites all three `WheneverEvent` filter slots, so an empty parent set turns a
    /// bare `ParentTarget` in `valid_card` — not only `valid_source` — into
    /// `TargetFilter::Any`. The install guard must inspect `valid_card` too.
    #[test]
    fn whenever_event_empty_parent_target_in_valid_card_skips_install() {
        empty_parent_target_in_slot_skips_install(|trigger| {
            trigger.valid_card = Some(TargetFilter::ParentTarget);
            trigger.valid_target = Some(TargetFilter::Player);
        });
    }

    /// CR 601.2c + CR 608.2c (PR #6884 blocker 2): sibling of the `valid_card` fixture
    /// — an empty bare `ParentTarget` in `valid_target` must likewise gate installation.
    #[test]
    fn whenever_event_empty_parent_target_in_valid_target_skips_install() {
        empty_parent_target_in_slot_skips_install(|trigger| {
            trigger.valid_target = Some(TargetFilter::ParentTarget);
        });
    }

    /// Review of PR #8749: the bind recurses into `And` / `Or` / `Not`, so a
    /// `ParentTarget` nested in a composite widens to `Any` on an empty parent set
    /// exactly like a bare one — but the guard tested only the top level, so the
    /// composite installed and over-fired. Both conditions share the one
    /// predicate, so the `WheneverEvent` fixture is enough to drive it;
    /// `the_over_fire_guard_covers_both_delayed_conditions` proves that both
    /// conditions (and `WhenNextEvent`'s `or_trigger`) reach the guard, and the
    /// `WheneverEvent` siblings above pin the three-slot enumeration.
    ///
    /// The printed shape is Rhino's Rampage's `valid_card`,
    /// `And { ParentTarget, Typed(creature an opponent controls) }`; the sibling
    /// here is a placeholder because the guard reads the shape, not the sibling.
    #[test]
    fn a_parent_target_nested_in_a_composite_is_gated_like_a_bare_one() {
        // One constructor per composite the binder recurses into, each taking
        // the reference so the SAME shape can be built pre-bind (`ParentTarget`)
        // and post-bind (`SpecificObject`). Sub-case one kills a top-level-only
        // guard, two an `And`-only recursion, three a predicate that never
        // descends into `Not`.
        let shapes: [fn(TargetFilter) -> TargetFilter; 3] = [
            |reference| TargetFilter::And {
                filters: vec![reference, TargetFilter::Player],
            },
            |reference| TargetFilter::Or {
                filters: vec![reference, TargetFilter::Player],
            },
            |reference| TargetFilter::Not {
                filter: Box::new(TargetFilter::And {
                    filters: vec![reference, TargetFilter::Player],
                }),
            },
        ];
        for shape in shapes {
            empty_parent_target_in_slot_skips_install(|trigger| {
                trigger.valid_card = Some(shape(TargetFilter::ParentTarget));
                trigger.valid_target = Some(TargetFilter::Player);
            });
        }

        // POSITIVE HALF ON THE SAME INPUTS: with a chosen parent each composite
        // installs, and the nested reference is bound to that object — so the
        // negatives above are the guard deciding, not the shapes being
        // unparseable.
        for shape in shapes {
            let mut state = GameState::new_two_player(42);
            let target = ObjectId(10);
            let mut trigger = TriggerDefinition::new(TriggerMode::DamageDone);
            trigger.damage_kind = DamageKindFilter::CombatOnly;
            trigger.valid_card = Some(shape(TargetFilter::ParentTarget));
            trigger.valid_target = Some(TargetFilter::Player);
            let ability = ResolvedAbility::new(
                Effect::CreateDelayedTrigger {
                    condition: DelayedTriggerCondition::WheneverEvent {
                        trigger: Box::new(trigger),
                        expiry: crate::types::ability::WheneverEventExpiry::EndOfTurn,
                    },
                    effect: Box::new(AbilityDefinition::new(
                        AbilityKind::Spell,
                        Effect::Draw {
                            count: QuantityExpr::Fixed { value: 1 },
                            target: TargetFilter::Controller,
                        },
                    )),
                    uses_tracked_set: false,
                },
                vec![TargetRef::Object(target)],
                ObjectId(5),
                PlayerId(0),
            );
            let mut events = Vec::new();
            resolve(&mut state, &ability, &mut events).unwrap();
            assert_eq!(
                state.delayed_triggers.len(),
                1,
                "with a chosen parent the composite must install"
            );
            let DelayedTriggerCondition::WheneverEvent { trigger, .. } =
                &state.delayed_triggers[0].condition
            else {
                panic!(
                    "expected WheneverEvent, got {:?}",
                    state.delayed_triggers[0].condition
                );
            };
            assert_eq!(
                trigger.valid_card,
                Some(shape(TargetFilter::SpecificObject { id: target })),
                "with a chosen parent the nested reference must bind to that object"
            );
        }
    }

    /// The one composite the guard must NOT gate: `Not { ParentTarget }` is
    /// claimed first by `normalize_contextual_filter`, which turns "other than the
    /// parent objects" with no parent objects into `Any` on purpose — an exclusion
    /// of nothing. That is the filter's own meaning, not a widened reference, so
    /// the trigger installs. Pinned because a predicate that simply recursed into
    /// every `Not` would refuse it, and this assertion would go red. It pins the
    /// EXEMPTION only — with the guard deleted outright it stays green, because
    /// the normaliser still yields `Any`; the guard itself is pinned next door.
    #[test]
    fn an_exclusion_of_the_parent_still_installs_on_an_empty_parent_set() {
        let mut state = GameState::new_two_player(42);
        let mut trigger = TriggerDefinition::new(TriggerMode::DamageDone);
        trigger.damage_kind = DamageKindFilter::CombatOnly;
        trigger.valid_source = Some(TargetFilter::Not {
            filter: Box::new(TargetFilter::ParentTarget),
        });
        trigger.valid_target = Some(TargetFilter::Player);
        let ability = ResolvedAbility::new(
            Effect::CreateDelayedTrigger {
                condition: DelayedTriggerCondition::WheneverEvent {
                    trigger: Box::new(trigger),
                    expiry: crate::types::ability::WheneverEventExpiry::EndOfTurn,
                },
                effect: Box::new(AbilityDefinition::new(
                    AbilityKind::Spell,
                    Effect::Draw {
                        count: QuantityExpr::Fixed { value: 1 },
                        target: TargetFilter::Controller,
                    },
                )),
                uses_tracked_set: false,
            },
            vec![],
            ObjectId(5),
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();
        assert_eq!(
            state.delayed_triggers.len(),
            1,
            "an exclusion of the parent must install even with no parent to exclude"
        );
        let DelayedTriggerCondition::WheneverEvent { trigger, .. } =
            &state.delayed_triggers[0].condition
        else {
            panic!(
                "expected WheneverEvent, got {:?}",
                state.delayed_triggers[0].condition
            );
        };
        assert_eq!(
            trigger.valid_source,
            Some(TargetFilter::Any),
            "an exclusion of no parent objects normalises to Any and is installed, not refused"
        );
    }

    /// CR 603.7b: an "until your next turn" `WheneverEvent` is a multi-fire trigger
    /// (`one_shot == false`) whose symbolic `AfterCreationTurn` expiry floor is
    /// stamped to the concrete creation turn at resolution (Kang Dynasty). Reverting
    /// the resolve-time stamp leaves the symbolic gate, and reverting the field
    /// drops the expiry entirely.
    #[test]
    fn whenever_event_until_controllers_next_turn_stamps_creation_turn() {
        use crate::types::ability::{TurnGate, WheneverEventExpiry};
        let mut state = GameState::new_two_player(42);
        state.turn_number = 7;
        let target = ObjectId(10);

        let mut trigger = TriggerDefinition::new(TriggerMode::DamageDone);
        trigger.damage_kind = DamageKindFilter::CombatOnly;
        trigger.valid_source = Some(TargetFilter::ParentTarget);
        trigger.valid_target = Some(TargetFilter::Player);

        let effect_def = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::Draw {
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Controller,
            },
        );
        let ability = ResolvedAbility::new(
            Effect::CreateDelayedTrigger {
                condition: DelayedTriggerCondition::WheneverEvent {
                    trigger: Box::new(trigger),
                    expiry: WheneverEventExpiry::UntilControllersNextTurn {
                        after: TurnGate::AfterCreationTurn,
                        ends: crate::types::ability::NextTurnExpiryBoundary::Start,
                    },
                },
                effect: Box::new(effect_def),
                uses_tracked_set: false,
            },
            vec![TargetRef::Object(target)],
            ObjectId(5),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        let installed = &state.delayed_triggers[0];
        assert!(!installed.one_shot, "WheneverEvent is multi-fire");
        let DelayedTriggerCondition::WheneverEvent { expiry, .. } = &installed.condition else {
            panic!("expected WheneverEvent, got {:?}", installed.condition);
        };
        assert_eq!(
            *expiry,
            WheneverEventExpiry::UntilControllersNextTurn {
                after: TurnGate::After(7),
                ends: crate::types::ability::NextTurnExpiryBoundary::Start,
            },
            "AfterCreationTurn must be stamped to After(creation turn = 7)"
        );
    }

    #[test]
    fn uses_tracked_set_binds_to_change_zone_all() {
        let mut state = GameState::new_two_player(42);
        // Register a tracked set
        state
            .tracked_object_sets
            .insert(TrackedSetId(1), vec![ObjectId(10), ObjectId(11)]);
        state.next_tracked_set_id = 2;

        let effect_def = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::ChangeZoneAll {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                origin: Some(Zone::Exile),
                destination: Zone::Battlefield,
                target: TargetFilter::Any,
                enters_under: None,
                enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                enters_attacking: false,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                library_position: None,
                library_shuffle: Default::default(),
                random_order: false,
                host_restriction: None,
            },
        );
        let ability = ResolvedAbility::new(
            Effect::CreateDelayedTrigger {
                condition: DelayedTriggerCondition::AtNextPhase { phase: Phase::End },
                effect: Box::new(effect_def),
                uses_tracked_set: true,
            },
            vec![],
            ObjectId(5),
            PlayerId(0),
        );
        let mut events = Vec::new();

        let result = resolve(&mut state, &ability, &mut events);
        assert!(result.is_ok());
        assert_eq!(state.delayed_triggers.len(), 1);

        // The delayed trigger's effect should reference the tracked set
        match &state.delayed_triggers[0].ability.effect {
            Effect::ChangeZoneAll { target, .. } => {
                assert_eq!(
                    *target,
                    TargetFilter::TrackedSet {
                        id: TrackedSetId(1)
                    }
                );
            }
            other => panic!("Expected ChangeZoneAll, got {:?}", other),
        }
    }

    #[test]
    fn uses_tracked_set_rebinds_filtered_change_zone_all() {
        let mut state = GameState::new_two_player(42);
        state
            .tracked_object_sets
            .insert(TrackedSetId(1), vec![ObjectId(10)]);
        state.next_tracked_set_id = 2;

        let effect_def = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::ChangeZoneAll {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                origin: Some(Zone::Exile),
                destination: Zone::Hand,
                target: TargetFilter::TrackedSetFiltered {
                    id: TrackedSetId(0),
                    filter: Box::new(TargetFilter::Any),
                    caused_by: None,
                },
                enters_under: None,
                enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                enters_attacking: false,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                library_position: None,
                library_shuffle: Default::default(),
                random_order: false,
                host_restriction: None,
            },
        );
        let ability = ResolvedAbility::new(
            Effect::CreateDelayedTrigger {
                condition: DelayedTriggerCondition::AtNextPhase { phase: Phase::End },
                effect: Box::new(effect_def),
                uses_tracked_set: true,
            },
            vec![],
            ObjectId(5),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).expect("resolve must succeed");

        let Effect::ChangeZoneAll { target, .. } = &state.delayed_triggers[0].ability.effect else {
            panic!("expected delayed ChangeZoneAll effect");
        };
        assert!(matches!(
            target,
            TargetFilter::TrackedSetFiltered {
                id: TrackedSetId(1),
                ..
            }
        ));
    }

    #[test]
    fn uses_tracked_set_binds_sub_ability_effects() {
        let mut state = GameState::new_two_player(42);
        state
            .tracked_object_sets
            .insert(TrackedSetId(1), vec![ObjectId(10)]);
        state.next_tracked_set_id = 2;

        let mut effect_def = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::Draw {
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Controller,
            },
        );
        effect_def.sub_ability = Some(Box::new(AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::ChangeZone {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                origin: None,
                destination: Zone::Battlefield,
                target: TargetFilter::TrackedSetFiltered {
                    id: TrackedSetId(0),
                    filter: Box::new(TargetFilter::Any),
                    caused_by: Some(crate::types::ability::ThisWayCause::Exiled),
                },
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
        )));
        effect_def.mode_abilities.push(AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::ChangeZoneAll {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                origin: Some(Zone::Exile),
                destination: Zone::Hand,
                target: TargetFilter::TrackedSet {
                    id: TrackedSetId(0),
                },
                enters_under: None,
                enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                enters_attacking: false,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                library_position: None,
                library_shuffle: Default::default(),
                random_order: false,
                host_restriction: None,
            },
        ));
        let ability = ResolvedAbility::new(
            Effect::CreateDelayedTrigger {
                condition: DelayedTriggerCondition::AtNextPhase { phase: Phase::End },
                effect: Box::new(effect_def),
                uses_tracked_set: true,
            },
            vec![],
            ObjectId(5),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).expect("resolve must succeed");

        let sub = state.delayed_triggers[0]
            .ability
            .sub_ability
            .as_deref()
            .expect("sub-ability chain must be preserved");
        match &sub.effect {
            Effect::ChangeZoneAll { origin, target, .. } => {
                assert_eq!(*origin, None);
                assert!(matches!(
                    target,
                    TargetFilter::TrackedSetFiltered {
                        id: TrackedSetId(1),
                        caused_by: Some(crate::types::ability::ThisWayCause::Exiled),
                        ..
                    }
                ));
            }
            other => panic!("Expected sub ChangeZoneAll, got {:?}", other),
        }

        let mode = state.delayed_triggers[0]
            .ability
            .mode_abilities
            .first()
            .expect("mode ability must be preserved");
        match mode.effect.as_ref() {
            Effect::ChangeZoneAll { target, .. } => {
                assert_eq!(
                    *target,
                    TargetFilter::TrackedSet {
                        id: TrackedSetId(1)
                    }
                );
            }
            other => panic!("Expected mode ChangeZoneAll, got {:?}", other),
        }
    }

    #[test]
    fn uses_tracked_set_binds_mode_ability_effects() {
        let mut state = GameState::new_two_player(42);
        state
            .tracked_object_sets
            .insert(TrackedSetId(1), vec![ObjectId(10)]);
        state.next_tracked_set_id = 2;

        let mode = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::ChangeZoneAll {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                origin: Some(Zone::Exile),
                destination: Zone::Hand,
                target: TargetFilter::TrackedSetFiltered {
                    id: TrackedSetId(0),
                    filter: Box::new(TargetFilter::Any),
                    caused_by: Some(crate::types::ability::ThisWayCause::Exiled),
                },
                enters_under: None,
                enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                enters_attacking: false,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                library_position: None,
                library_shuffle: Default::default(),
                random_order: false,
                host_restriction: None,
            },
        );
        let effect_def = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::Draw {
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Controller,
            },
        )
        .with_modal(
            crate::types::ability::ModalChoice {
                min_choices: 1,
                max_choices: 1,
                mode_count: 1,
                ..Default::default()
            },
            vec![mode],
        );
        let ability = ResolvedAbility::new(
            Effect::CreateDelayedTrigger {
                condition: DelayedTriggerCondition::AtNextPhase { phase: Phase::End },
                effect: Box::new(effect_def),
                uses_tracked_set: true,
            },
            vec![],
            ObjectId(5),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).expect("resolve must succeed");

        let mode = state.delayed_triggers[0]
            .ability
            .mode_abilities
            .first()
            .expect("delayed modal must retain its mode");
        assert!(matches!(
            mode.effect.as_ref(),
            Effect::ChangeZoneAll {
                target: TargetFilter::TrackedSetFiltered {
                    id: TrackedSetId(1),
                    caused_by: Some(crate::types::ability::ThisWayCause::Exiled),
                    ..
                },
                ..
            }
        ));
    }

    #[test]
    fn uses_tracked_set_binds_nested_delayed_effects() {
        let mut state = GameState::new_two_player(42);
        state
            .tracked_object_sets
            .insert(TrackedSetId(1), vec![ObjectId(10)]);
        state.next_tracked_set_id = 2;

        let nested_payload = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::ChangeZoneAll {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                origin: Some(Zone::Exile),
                destination: Zone::Hand,
                target: TargetFilter::TrackedSetFiltered {
                    id: TrackedSetId(0),
                    filter: Box::new(TargetFilter::Any),
                    caused_by: None,
                },
                enters_under: None,
                enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                enters_attacking: false,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                library_position: None,
                library_shuffle: Default::default(),
                random_order: false,
                host_restriction: None,
            },
        );
        let nested_delayed = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::CreateDelayedTrigger {
                condition: DelayedTriggerCondition::AtNextPhase { phase: Phase::End },
                effect: Box::new(nested_payload),
                uses_tracked_set: true,
            },
        );
        let ability = ResolvedAbility::new(
            Effect::CreateDelayedTrigger {
                condition: DelayedTriggerCondition::AtNextPhase { phase: Phase::End },
                effect: Box::new(nested_delayed),
                uses_tracked_set: true,
            },
            vec![],
            ObjectId(5),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).expect("resolve must succeed");

        let Effect::CreateDelayedTrigger { effect, .. } = &state.delayed_triggers[0].ability.effect
        else {
            panic!("expected nested delayed effect");
        };
        let Effect::ChangeZoneAll { target, .. } = &*effect.effect else {
            panic!("expected nested delayed ChangeZoneAll effect");
        };
        assert!(matches!(
            target,
            TargetFilter::TrackedSetFiltered {
                id: TrackedSetId(1),
                ..
            }
        ));
    }

    #[test]
    fn uses_tracked_set_resolves_sentinel() {
        let mut state = GameState::new_two_player(42);
        state
            .tracked_object_sets
            .insert(TrackedSetId(1), vec![ObjectId(10)]);
        state.next_tracked_set_id = 2;

        // The ChangeZone upgrade must preserve the tracked-set filter and bind
        // its sentinel, rather than dropping it to an unfiltered tracked set.
        let effect_def = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::ChangeZone {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                origin: None,
                destination: Zone::Battlefield,
                target: TargetFilter::TrackedSetFiltered {
                    id: TrackedSetId(0),
                    filter: Box::new(TargetFilter::Any),
                    caused_by: Some(crate::types::ability::ThisWayCause::Exiled),
                },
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
        );
        let ability = ResolvedAbility::new(
            Effect::CreateDelayedTrigger {
                condition: DelayedTriggerCondition::AtNextPhase { phase: Phase::End },
                effect: Box::new(effect_def),
                uses_tracked_set: true,
            },
            vec![],
            ObjectId(5),
            PlayerId(0),
        );
        let mut events = Vec::new();

        let result = resolve(&mut state, &ability, &mut events);
        assert!(result.is_ok());

        // Should be upgraded to ChangeZoneAll with the filtered tracked set
        // intact and its sentinel resolved; origin stays unset so runtime derives
        // member zones when firing.
        match &state.delayed_triggers[0].ability.effect {
            Effect::ChangeZoneAll {
                origin,
                destination,
                target,
                ..
            } => {
                assert_eq!(*origin, None);
                assert_eq!(*destination, Zone::Battlefield);
                assert!(matches!(
                    target,
                    TargetFilter::TrackedSetFiltered {
                        id: TrackedSetId(1),
                        filter,
                        caused_by: Some(crate::types::ability::ThisWayCause::Exiled),
                    } if matches!(filter.as_ref(), TargetFilter::Any)
                ));
            }
            other => panic!("Expected ChangeZoneAll, got {:?}", other),
        }
    }

    /// CR 400.7 + CR 603.7c (issue #7100): tracked-set binding must retain a
    /// parent-object anaphor long enough to capture its incarnation. A later
    /// zone change creates a new object that the delayed member scan cannot
    /// affect, while the original incarnation remains eligible.
    #[test]
    fn tracked_set_delayed_change_zone_preserves_parent_target_incarnation() {
        let mut state = GameState::new_two_player(42);
        let creature = crate::game::zones::create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Eerie Interlude target".to_string(),
            Zone::Battlefield,
        );
        let set_id = TrackedSetId(1);
        state.tracked_object_sets.insert(set_id, vec![creature]);
        state.chain_tracked_set_id = Some(set_id);
        state.next_tracked_set_id = 2;

        let effect = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::ChangeZone {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                origin: Some(Zone::Battlefield),
                destination: Zone::Exile,
                target: TargetFilter::ParentTarget,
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
        );
        let create = ResolvedAbility::new(
            Effect::CreateDelayedTrigger {
                condition: DelayedTriggerCondition::AtNextPhase { phase: Phase::End },
                effect: Box::new(effect),
                uses_tracked_set: true,
            },
            vec![TargetRef::Object(creature)],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve(&mut state, &create, &mut events).expect("delayed trigger installs");

        let delayed = state.delayed_triggers[0].ability.clone();
        assert_eq!(delayed.target_incarnations.len(), 1);
        assert!(delayed.target_pin_is_current(creature, &state));
        assert!(matches!(
            &delayed.effect,
            Effect::ChangeZoneAll {
                target: TargetFilter::TrackedSetFiltered { id, filter, .. },
                ..
            } if *id == set_id && matches!(filter.as_ref(), TargetFilter::ParentTarget)
        ));

        crate::game::effects::resolve_ability_chain(&mut state, &delayed, &mut events, 0)
            .expect("current delayed trigger resolves");
        assert_eq!(state.objects[&creature].zone, Zone::Exile);

        crate::game::zones::move_to_zone(&mut state, creature, Zone::Graveyard, &mut events);
        crate::game::zones::move_to_zone(&mut state, creature, Zone::Battlefield, &mut events);
        let stale_delayed = state.delayed_triggers[0].ability.clone();
        assert!(!stale_delayed.target_pin_is_current(creature, &state));

        crate::game::effects::resolve_ability_chain(&mut state, &stale_delayed, &mut events, 0)
            .expect("stale delayed trigger resolves");
        assert_eq!(
            state.objects[&creature].zone,
            Zone::Battlefield,
            "a later incarnation must not be matched through the tracked set"
        );
    }

    // Real cards: Devouring Tendrils ("Target creature you control deals damage equal to its power
    // to target creature or planeswalker you don't control. When the permanent you don't control
    // dies this turn, you gain 2 life.") exhibits part of this shape (Devouring Tendrils parses to
    // exactly TargetOnly -> DealDamage -> CreateDelayedTrigger WhenDies{ParentTarget} -> GainLife;
    // its second target can be illegal while the first keeps the spell resolving. It covers only
    // the WhenDies arm; the test also sweeps leaves/enters/dies-or-exiled at unit level). Shape: A
    // delayed 'when that creature dies/leaves/enters/dies-or-is-exiled, gain 3 life' keyed on the
    // parent target is not created when that announcement is illegal, only when unassigned.
    #[test]
    fn zone_conditions_distinguish_unavailable_and_unassigned_parent_bindings() {
        for condition in [
            DelayedTriggerCondition::WhenDies {
                filter: TargetFilter::ParentTarget,
                lifetime: DelayedTriggerLifetime::Persistent,
            },
            DelayedTriggerCondition::WhenLeavesPlayFiltered {
                filter: TargetFilter::ParentTarget,
                lifetime: DelayedTriggerLifetime::Persistent,
            },
            DelayedTriggerCondition::WhenEntersBattlefield {
                filter: TargetFilter::ParentTarget,
                lifetime: DelayedTriggerLifetime::Persistent,
            },
            DelayedTriggerCondition::WhenDiesOrExiled {
                filter: TargetFilter::ParentTarget,
                lifetime: DelayedTriggerLifetime::Persistent,
            },
        ] {
            for reason in [
                None,
                Some(ParentTargetMissingReason::IllegalAnnouncement {
                    origin: TargetReadOrigin::OwnAnnouncement,
                }),
                Some(ParentTargetMissingReason::IllegalAnnouncement {
                    origin: TargetReadOrigin::ParentAnnouncement,
                }),
            ] {
                let mut state = GameState::new_two_player(42);
                let mut ability = ResolvedAbility::new(
                    Effect::CreateDelayedTrigger {
                        condition: condition.clone(),
                        effect: Box::new(AbilityDefinition::new(
                            AbilityKind::Spell,
                            Effect::GainLife {
                                amount: QuantityExpr::Fixed { value: 3 },
                                player: TargetFilter::Controller,
                            },
                        )),
                        uses_tracked_set: false,
                    },
                    vec![],
                    ObjectId(5),
                    PlayerId(0),
                );
                ability.parent_target_missing_reason = reason;
                let mut events = Vec::new();
                resolve(&mut state, &ability, &mut events).unwrap();
                assert_eq!(
                    state.delayed_triggers.len(),
                    usize::from(reason.is_none()),
                    "condition={condition:?}, provenance={reason:?}"
                );
                assert!(events.iter().any(|event| matches!(
                    event,
                    GameEvent::EffectResolved {
                        kind: EffectKind::CreateDelayedTrigger,
                        ..
                    }
                )));
                if reason.is_none() {
                    let groups = condition_filter_groups(&mut state.delayed_triggers[0].condition);
                    assert!(
                        groups
                            .into_iter()
                            .flatten()
                            .all(|filter| *filter == TargetFilter::Any),
                        "ordinary unassigned-empty binding keeps its existing wildcard"
                    );
                }
            }
        }
    }

    #[test]
    fn uses_tracked_set_binds_zone_change_condition_filter() {
        let mut state = GameState::new_two_player(42);
        state
            .tracked_object_sets
            .insert(TrackedSetId(1), vec![ObjectId(10)]);
        state.next_tracked_set_id = 2;

        let effect_def = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::PutCounter {
                counter_type: CounterType::Plus1Plus1,
                count: QuantityExpr::Fixed { value: 2 },
                target: TargetFilter::TriggeringSource,
            },
        );
        let ability = ResolvedAbility::new(
            Effect::CreateDelayedTrigger {
                condition: DelayedTriggerCondition::WhenEntersBattlefield {
                    filter: TargetFilter::ParentTarget,
                    lifetime: DelayedTriggerLifetime::Persistent,
                },
                effect: Box::new(effect_def),
                uses_tracked_set: true,
            },
            vec![],
            ObjectId(5),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).expect("resolve must succeed");
        assert_eq!(
            state.delayed_triggers[0].ability.targets,
            vec![],
            "no current_trigger_event means TriggeringSource snapshot is empty"
        );
        assert_eq!(
            state.delayed_triggers[0].condition,
            DelayedTriggerCondition::WhenEntersBattlefield {
                filter: TargetFilter::TrackedSet {
                    id: TrackedSetId(1)
                },
                lifetime: DelayedTriggerLifetime::Persistent,
            },
            "tracked-set delayed trigger conditions must match only the captured objects"
        );
    }

    #[test]
    fn tracked_subject_and_controller_bind_current_set_in_every_zone_condition() {
        let controlled = TargetFilter::Typed(TypedFilter::default().controller(ControllerRef::You));
        let composite = TargetFilter::And {
            filters: vec![TargetFilter::ParentTarget, controlled.clone()],
        };
        let conditions = [
            DelayedTriggerCondition::WhenDies {
                filter: composite.clone(),
                lifetime: DelayedTriggerLifetime::Persistent,
            },
            DelayedTriggerCondition::WhenLeavesPlayFiltered {
                filter: composite.clone(),
                lifetime: DelayedTriggerLifetime::Persistent,
            },
            DelayedTriggerCondition::WhenEntersBattlefield {
                filter: composite.clone(),
                lifetime: DelayedTriggerLifetime::Persistent,
            },
            DelayedTriggerCondition::WhenDiesOrExiled {
                filter: composite,
                lifetime: DelayedTriggerLifetime::Persistent,
            },
        ];

        for condition in conditions {
            assert!(condition_names_referent_zone_change(&condition));
            let mut state = GameState::new_two_player(42);
            state
                .tracked_object_sets
                .insert(TrackedSetId(1), vec![ObjectId(11)]);
            state
                .tracked_object_sets
                .insert(TrackedSetId(2), vec![ObjectId(10)]);
            state.chain_tracked_set_id = Some(TrackedSetId(2));
            state.next_tracked_set_id = 3;
            let effect = AbilityDefinition::new(
                AbilityKind::Spell,
                Effect::Draw {
                    count: QuantityExpr::Fixed { value: 1 },
                    target: TargetFilter::Controller,
                },
            );
            let ability = ResolvedAbility::new(
                Effect::CreateDelayedTrigger {
                    condition: condition.clone(),
                    effect: Box::new(effect),
                    uses_tracked_set: true,
                },
                vec![TargetRef::Object(ObjectId(99))],
                ObjectId(5),
                PlayerId(1),
            );
            resolve(&mut state, &ability, &mut Vec::new()).expect("delayed creation");
            assert_eq!(state.delayed_triggers.len(), 1);
            assert_eq!(state.delayed_triggers[0].controller, PlayerId(1));
            let expected_filter = TargetFilter::And {
                filters: vec![
                    TargetFilter::TrackedSet {
                        id: TrackedSetId(2),
                    },
                    controlled.clone(),
                ],
            };
            let expected = match condition {
                DelayedTriggerCondition::WhenDies { .. } => DelayedTriggerCondition::WhenDies {
                    filter: expected_filter,
                    lifetime: DelayedTriggerLifetime::Persistent,
                },
                DelayedTriggerCondition::WhenLeavesPlayFiltered { .. } => {
                    DelayedTriggerCondition::WhenLeavesPlayFiltered {
                        filter: expected_filter,
                        lifetime: DelayedTriggerLifetime::Persistent,
                    }
                }
                DelayedTriggerCondition::WhenEntersBattlefield { .. } => {
                    DelayedTriggerCondition::WhenEntersBattlefield {
                        filter: expected_filter,
                        lifetime: DelayedTriggerLifetime::Persistent,
                    }
                }
                DelayedTriggerCondition::WhenDiesOrExiled { .. } => {
                    DelayedTriggerCondition::WhenDiesOrExiled {
                        filter: expected_filter,
                        lifetime: DelayedTriggerLifetime::Persistent,
                    }
                }
                other => panic!("unexpected zone condition {other:?}"),
            };
            assert_eq!(state.delayed_triggers[0].condition, expected);
        }

        assert!(!condition_names_referent_zone_change(
            &DelayedTriggerCondition::WhenDies {
                filter: TargetFilter::And {
                    filters: vec![TargetFilter::SelfRef, controlled],
                },
                lifetime: DelayedTriggerLifetime::Persistent,
            }
        ));
    }

    #[test]
    fn untracked_composite_subject_binds_parent_object_without_a_set() {
        let mut state = GameState::new_two_player(42);
        state
            .tracked_object_sets
            .insert(TrackedSetId(1), vec![ObjectId(11)]);
        state.next_tracked_set_id = 2;
        let controller_filter =
            TargetFilter::Typed(TypedFilter::default().controller(ControllerRef::You));
        let effect = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::Draw {
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Controller,
            },
        );
        let ability = ResolvedAbility::new(
            Effect::CreateDelayedTrigger {
                condition: DelayedTriggerCondition::WhenDies {
                    filter: TargetFilter::And {
                        filters: vec![TargetFilter::ParentTarget, controller_filter.clone()],
                    },
                    lifetime: DelayedTriggerLifetime::Persistent,
                },
                effect: Box::new(effect),
                uses_tracked_set: false,
            },
            vec![TargetRef::Object(ObjectId(10))],
            ObjectId(5),
            PlayerId(0),
        );
        resolve(&mut state, &ability, &mut Vec::new()).expect("delayed creation");
        assert_eq!(
            state.delayed_triggers[0].condition,
            DelayedTriggerCondition::WhenDies {
                filter: TargetFilter::And {
                    filters: vec![
                        TargetFilter::SpecificObject { id: ObjectId(10) },
                        controller_filter,
                    ],
                },
                lifetime: DelayedTriggerLifetime::Persistent,
            }
        );
    }

    /// CR 603.7c + CR 608.2k (issue #762): a single-target "when that creature
    /// dies" delayed trigger — no tracked set registered — must bind its
    /// `WhenDies { ParentTarget }` condition filter to the parent's chosen
    /// object. This is the unit-level proof of the Scarblade's Malice fix: with
    /// `uses_tracked_set: true` but no tracked set present, the tracked-set
    /// rewrite is skipped and the contextual bind rewrites
    /// `ParentTarget` → `SpecificObject { victim }`.
    #[test]
    fn when_dies_parent_target_binds_to_specific_victim_without_tracked_set() {
        let mut state = GameState::new_two_player(42);
        let victim = ObjectId(10);

        // Mirror the real card: uses_tracked_set is true, but NO tracked set is
        // registered, so latest_tracked_set_id is None.
        let effect_def = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::Draw {
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Controller,
            },
        );
        let ability = ResolvedAbility::new(
            Effect::CreateDelayedTrigger {
                condition: DelayedTriggerCondition::WhenDies {
                    filter: TargetFilter::ParentTarget,
                    lifetime: DelayedTriggerLifetime::Persistent,
                },
                effect: Box::new(effect_def),
                uses_tracked_set: true,
            },
            vec![TargetRef::Object(victim)],
            ObjectId(5),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).expect("resolve must succeed");
        assert_eq!(
            state.delayed_triggers[0].condition,
            DelayedTriggerCondition::WhenDies {
                filter: TargetFilter::SpecificObject { id: victim },
                lifetime: DelayedTriggerLifetime::Persistent,
            },
            "single-target WhenDies must bind ParentTarget to the chosen victim, \
             not leave it unbound (0 tokens on Scarblade's Malice)"
        );
    }

    /// CR 603.7 + CR 608.2c: reorder non-regression — a genuine "those cards"
    /// tracked-set `WhenLeavesPlayFiltered { ParentTarget }` (Ugin the Ineffable
    /// / Lagrella class) must rewrite to `TrackedSet` FIRST, then pass through
    /// the single-target contextual bind untouched. If the reorder were wrong,
    /// the contextual bind would pre-empt it and bind to `SpecificObject`,
    /// breaking those cards.
    #[test]
    fn tracked_set_leaves_play_condition_survives_contextual_bind() {
        let mut state = GameState::new_two_player(42);
        state
            .tracked_object_sets
            .insert(TrackedSetId(1), vec![ObjectId(10)]);
        state.next_tracked_set_id = 2;

        let effect_def = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::Draw {
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Controller,
            },
        );
        // Non-empty parent targets — if the contextual bind ran first it would
        // rewrite ParentTarget to SpecificObject(99) and clobber the tracked set.
        let ability = ResolvedAbility::new(
            Effect::CreateDelayedTrigger {
                condition: DelayedTriggerCondition::WhenLeavesPlayFiltered {
                    filter: TargetFilter::ParentTarget,
                    lifetime: DelayedTriggerLifetime::Persistent,
                },
                effect: Box::new(effect_def),
                uses_tracked_set: true,
            },
            vec![TargetRef::Object(ObjectId(99))],
            ObjectId(5),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).expect("resolve must succeed");
        assert_eq!(
            state.delayed_triggers[0].condition,
            DelayedTriggerCondition::WhenLeavesPlayFiltered {
                filter: TargetFilter::TrackedSet {
                    id: TrackedSetId(1)
                },
                lifetime: DelayedTriggerLifetime::Persistent,
            },
            "tracked-set condition rewrite must run BEFORE the single-target \
             contextual bind, so ParentTarget → TrackedSet passes through untouched"
        );
    }

    /// CR 603.7c: a `WhenLeavesPlayFiltered { SelfRef }` (animate-dead class)
    /// must resolve with its filter UNCHANGED — `SelfRef` is neither
    /// `ParentTarget` nor a tracked set, so it flows through
    /// `concrete_parent_target_filter`'s `other => other` arm untouched.
    #[test]
    fn self_ref_leaves_play_condition_passes_through_unchanged() {
        let mut state = GameState::new_two_player(42);

        let effect_def = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::Draw {
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Controller,
            },
        );
        let ability = ResolvedAbility::new(
            Effect::CreateDelayedTrigger {
                condition: DelayedTriggerCondition::WhenLeavesPlayFiltered {
                    filter: TargetFilter::SelfRef,
                    lifetime: DelayedTriggerLifetime::Persistent,
                },
                effect: Box::new(effect_def),
                uses_tracked_set: false,
            },
            vec![TargetRef::Object(ObjectId(7))],
            ObjectId(5),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).expect("resolve must succeed");
        assert_eq!(
            state.delayed_triggers[0].condition,
            DelayedTriggerCondition::WhenLeavesPlayFiltered {
                filter: TargetFilter::SelfRef,
                lifetime: DelayedTriggerLifetime::Persistent,
            },
            "SelfRef condition filters must pass through the contextual bind unchanged"
        );
    }

    /// CR 505.1 + CR 603.7a: `AtNextPhaseForPlayer` player field is emitted
    /// by the parser as a `PlayerId(0)` placeholder (compile-time AST has no
    /// access to runtime player ids). `resolve()` rewrites it to
    /// `ability.controller` so the delayed trigger fires on the correct
    /// player's turn.
    #[test]
    fn at_next_phase_for_player_rebinds_placeholder_to_controller() {
        let mut state = GameState::new_two_player(42);
        let effect_def = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::Draw {
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Controller,
            },
        );
        // Cast by PlayerId(1), with the placeholder PlayerId(0) in the
        // condition. Resolver must rewrite to PlayerId(1).
        let ability = ResolvedAbility::new(
            Effect::CreateDelayedTrigger {
                condition: DelayedTriggerCondition::AtNextPhaseForPlayer {
                    phase: Phase::PreCombatMain,
                    player: PlayerId(0),
                    gate: crate::types::ability::TurnGate::None,
                    binding: crate::types::ability::DelayedTriggerPlayerBinding::Controller,
                },
                effect: Box::new(effect_def),
                uses_tracked_set: false,
            },
            vec![],
            ObjectId(5),
            PlayerId(1),
        );
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).expect("resolve must succeed");
        assert_eq!(state.delayed_triggers.len(), 1);
        assert_eq!(
            state.delayed_triggers[0].condition,
            DelayedTriggerCondition::AtNextPhaseForPlayer {
                phase: Phase::PreCombatMain,
                player: PlayerId(1),
                gate: crate::types::ability::TurnGate::None,
                binding: crate::types::ability::DelayedTriggerPlayerBinding::Controller,
            },
            "placeholder player must be rewritten to ability.controller"
        );
    }

    /// Move `id` off the battlefield into the graveyard and make that move the
    /// current trigger event, as a dies trigger resolving sees it.
    fn depart_to_graveyard_as_trigger_event(state: &mut GameState, id: ObjectId) {
        let mut events = Vec::new();
        crate::game::zones::move_to_zone(state, id, Zone::Graveyard, &mut events);
        let departure = events
            .into_iter()
            .find(|event| {
                matches!(
                    event,
                    GameEvent::ZoneChanged {
                        object_id,
                        from: Some(Zone::Battlefield),
                        ..
                    } if *object_id == id
                )
            })
            .expect("the departure is recorded");
        state.current_trigger_event = Some(departure);
    }

    fn delayed_return(
        condition: DelayedTriggerCondition,
        payload: Effect,
        targets: Vec<TargetRef>,
        source: ObjectId,
        controller: PlayerId,
    ) -> ResolvedAbility {
        ResolvedAbility::new(
            Effect::CreateDelayedTrigger {
                condition,
                effect: Box::new(AbilityDefinition::new(AbilityKind::Spell, payload)),
                uses_tracked_set: false,
            },
            targets,
            source,
            controller,
        )
    }

    fn return_to_battlefield() -> Effect {
        Effect::ChangeZone {
            actor: crate::types::ability::LibraryInstructionActor::Controller,
            library_shuffle: Default::default(),
            origin: None,
            destination: Zone::Battlefield,
            target: TargetFilter::ParentTarget,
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
        }
    }

    /// V9 — CR 603.7e + CR 108.3: "their next upkeep" after "under its owner's
    /// control" names the owner of the payload's creation referent, not the
    /// controller of the ability that creates the delayed trigger. The sibling
    /// `Controller` binding keeps the controller.
    #[test]
    fn parent_target_owner_binds_the_creation_referents_owner() {
        use crate::types::ability::{DelayedTriggerPlayerBinding as B, TurnGate};
        for (binding, expected) in [
            (B::ParentTargetOwner, PlayerId(1)),
            (B::Controller, PlayerId(0)),
        ] {
            let mut state = GameState::new_two_player(42);
            let source = crate::game::zones::create_object(
                &mut state,
                CardId(1),
                PlayerId(0),
                "Creator".to_string(),
                Zone::Battlefield,
            );
            let dying = crate::game::zones::create_object(
                &mut state,
                CardId(2),
                PlayerId(1),
                "Dying".to_string(),
                Zone::Battlefield,
            );
            depart_to_graveyard_as_trigger_event(&mut state, dying);
            let ability = delayed_return(
                DelayedTriggerCondition::AtNextPhaseForPlayer {
                    phase: Phase::Upkeep,
                    player: PlayerId(0),
                    gate: TurnGate::None,
                    binding,
                },
                return_to_battlefield(),
                vec![],
                source,
                PlayerId(0),
            );
            resolve(&mut state, &ability, &mut Vec::new()).expect("resolve must succeed");
            assert_eq!(state.delayed_triggers.len(), 1);
            assert_eq!(
                state.delayed_triggers[0].ability.targets,
                vec![TargetRef::Object(dying)],
                "reach-guard: the referent came from the creation event"
            );
            assert!(
                matches!(
                    state.delayed_triggers[0].condition,
                    DelayedTriggerCondition::AtNextPhaseForPlayer { player, .. } if player == expected
                ),
                "{binding:?}: {:?}",
                state.delayed_triggers[0].condition
            );
        }
    }

    /// G1-G5 — CR 603.7c + CR 400.7e + CR 731.3c: the creation-referent binding
    /// (arrival pin, merged components) acts only for a phase-delayed payload
    /// inside the parent-target arm's own pin gate, for a referent the creation
    /// event supplied, and adds components only for a resumable `ChangeZone`
    /// root. Every sibling differs from G1 in one input and keeps the binding
    /// the arm produced before (its snapshot, live pins or none). Synthetic
    /// payloads: no printed graveyard-destination dies trigger creates an
    /// expects-move or event-delayed `ParentTarget` delayed ability.
    mod creation_referent_binding_gate {
        use super::*;
        use crate::game::game_object::ObjectIncarnationRefExt;
        use crate::types::identifiers::ObjectIncarnationRef;

        struct Fixture {
            state: GameState,
            source: ObjectId,
            subject: ObjectId,
            component: ObjectId,
            departed: ObjectIncarnationRef,
        }

        /// A non-source merged creature (survivor plus one split component)
        /// dies; before the creating ability resolves, the survivor is put back
        /// into the graveyard (library, then graveyard), so it is a new object.
        fn fixture() -> Fixture {
            let mut state = GameState::new_two_player(42);
            let source = crate::game::zones::create_object(
                &mut state,
                CardId(1),
                PlayerId(0),
                "Creator".to_string(),
                Zone::Battlefield,
            );
            let subject = crate::game::zones::create_object(
                &mut state,
                CardId(2),
                PlayerId(0),
                "Survivor".to_string(),
                Zone::Battlefield,
            );
            let component = crate::game::zones::create_object(
                &mut state,
                CardId(3),
                PlayerId(0),
                "Component".to_string(),
                Zone::Battlefield,
            );
            crate::game::merge::merge_object_onto(
                &mut state,
                component,
                subject,
                crate::game::merge::MergeSide::Bottom,
                &mut Vec::new(),
            );
            let departed = ObjectIncarnationRef::from_object(&state.objects[&subject]);
            depart_to_graveyard_as_trigger_event(&mut state, subject);
            assert_eq!(state.objects[&component].zone, Zone::Graveyard);
            crate::game::zones::move_to_zone(&mut state, subject, Zone::Library, &mut Vec::new());
            crate::game::zones::move_to_zone(&mut state, subject, Zone::Graveyard, &mut Vec::new());
            Fixture {
                state,
                source,
                subject,
                component,
                departed,
            }
        }

        fn live(fixture: &Fixture, id: ObjectId) -> ObjectIncarnationRef {
            ObjectIncarnationRef::from_object(&fixture.state.objects[&id])
        }

        fn bind(
            fixture: &mut Fixture,
            condition: DelayedTriggerCondition,
            payload: Effect,
            targets: Vec<TargetRef>,
        ) -> (Vec<TargetRef>, Vec<ObjectIncarnationRef>) {
            let ability = delayed_return(condition, payload, targets, fixture.source, PlayerId(0));
            resolve(&mut fixture.state, &ability, &mut Vec::new()).expect("resolve must succeed");
            let delayed = fixture.state.delayed_triggers.last().expect("installed");
            (
                delayed.ability.targets.clone(),
                delayed.ability.target_incarnations.clone(),
            )
        }

        fn end_step() -> DelayedTriggerCondition {
            DelayedTriggerCondition::AtNextPhase { phase: Phase::End }
        }

        /// G1 — qualifying (Marchesa shape): the departed subject's pin can never
        /// be current again, and the component is bound with its live pin.
        #[test]
        fn g1_phase_delayed_change_zone_binds_every_departure_object() {
            let mut fixture = fixture();
            let (targets, pins) = bind(&mut fixture, end_step(), return_to_battlefield(), vec![]);
            assert_eq!(
                targets,
                vec![
                    TargetRef::Object(fixture.subject),
                    TargetRef::Object(fixture.component)
                ]
            );
            assert_eq!(
                pins,
                vec![fixture.departed, live(&fixture, fixture.component)]
            );
            assert!(!pins[0].is_current(&fixture.state));
        }

        /// G2 — preservation: a condition that expects the referent to move
        /// (nearest printed: Animate Dead, Oubliette, Lagrella) keeps its
        /// binding: no pins, no components.
        #[test]
        fn g2_condition_expecting_the_referent_to_move_keeps_its_binding() {
            let mut fixture = fixture();
            let (targets, pins) = bind(
                &mut fixture,
                DelayedTriggerCondition::WhenLeavesPlayFiltered {
                    filter: TargetFilter::ParentTarget,
                    lifetime: DelayedTriggerLifetime::Persistent,
                },
                return_to_battlefield(),
                vec![],
            );
            assert_eq!(targets, vec![TargetRef::Object(fixture.subject)]);
            assert!(pins.is_empty());
        }

        /// G2' — preservation: a phase-delayed payload that names the parent
        /// only through a player it derives (no object pin) keeps its binding.
        #[test]
        fn g2_phase_delayed_payload_without_an_object_pin_keeps_its_binding() {
            let mut fixture = fixture();
            let (targets, pins) = bind(
                &mut fixture,
                end_step(),
                Effect::Draw {
                    count: QuantityExpr::Fixed { value: 1 },
                    target: TargetFilter::ParentTargetOwner,
                },
                vec![],
            );
            assert_eq!(targets, vec![TargetRef::Object(fixture.subject)]);
            assert!(pins.is_empty());
        }

        /// G3 — an event-delayed condition (nearest printed: Long River Lurker)
        /// gets no components. Its subject was put back before the creator
        /// resolved, so it is pinned to its departed incarnation: a later
        /// firing must not return the new object (CR 603.7c + CR 400.7).
        #[test]
        fn g3_event_delayed_condition_keeps_its_binding() {
            let mut fixture = fixture();
            let (targets, pins) = bind(
                &mut fixture,
                DelayedTriggerCondition::WheneverEvent {
                    trigger: Box::new(TriggerDefinition::new(TriggerMode::DamageDone)),
                    expiry: crate::types::ability::WheneverEventExpiry::EndOfTurn,
                },
                return_to_battlefield(),
                vec![],
            );
            assert_eq!(targets, vec![TargetRef::Object(fixture.subject)]);
            assert_eq!(pins, vec![fixture.departed]);
            assert!(!pins[0].is_current(&fixture.state));
        }

        /// G4 — a `Bounce` root (The Locust God shape) takes the arrival pin
        /// but no components: Bounce abandons remaining targets on a pause.
        #[test]
        fn g4_bounce_root_takes_the_arrival_pin_but_no_components() {
            let mut fixture = fixture();
            let (targets, pins) = bind(
                &mut fixture,
                end_step(),
                Effect::Bounce {
                    target: TargetFilter::ParentTarget,
                    destination: None,
                    selection: BounceSelection::Targeted,
                },
                vec![],
            );
            assert_eq!(targets, vec![TargetRef::Object(fixture.subject)]);
            assert_eq!(pins, vec![fixture.departed]);
        }

        /// G5 — a chained referent (Flickerwisp shape: the creating chain names
        /// the object) keeps today's live pin and gets no components.
        #[test]
        fn g5_chained_referent_keeps_its_binding() {
            let mut fixture = fixture();
            let subject = fixture.subject;
            let (targets, pins) = bind(
                &mut fixture,
                end_step(),
                return_to_battlefield(),
                vec![TargetRef::Object(subject)],
            );
            assert_eq!(targets, vec![TargetRef::Object(subject)]);
            assert_eq!(pins, vec![live(&fixture, subject)]);
        }
    }

    /// CR 603.7a + CR 608.2c (Faramir, Prince of Ithilien — "At the beginning
    /// of that player's next end step"): a `ChosenPlayer` binding with no
    /// chosen player at that index is a malformed chain and must FAIL CLOSED
    /// with an error in every build — never a controller fallback (which
    /// would fire the delayed body on the wrong player's turn) or a silent
    /// drop (which would swallow the trigger in release while debug tests
    /// pass).
    ///
    /// Faramir's verbatim Oracle ("At the beginning of your end step, choose
    /// an opponent. At the beginning of that player's next end step, ...")
    /// always records the choice, so no printed card drives this arm — like
    /// the over-fire-guard pin above, a hand-built ability is the honest
    /// instrument for the refusal path, not a shortcut.
    ///
    /// Revert-to-red: replacing the `None` arm with a fallback or a silent
    /// `Ok` lets this resolve succeed and the first assertion fails.
    #[test]
    fn chosen_player_binding_without_choice_fails_closed() {
        let mut state = GameState::new_two_player(42);
        let effect_def = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::Draw {
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Controller,
            },
        );
        // `chosen_players` is empty: no "choose an opponent" answer exists for
        // index 0 to resolve against.
        let ability = ResolvedAbility::new(
            Effect::CreateDelayedTrigger {
                condition: DelayedTriggerCondition::AtNextPhaseForPlayer {
                    phase: Phase::End,
                    player: PlayerId(0),
                    gate: crate::types::ability::TurnGate::None,
                    binding: crate::types::ability::DelayedTriggerPlayerBinding::ChosenPlayer {
                        index: 0,
                    },
                },
                effect: Box::new(effect_def),
                uses_tracked_set: false,
            },
            vec![],
            ObjectId(5),
            PlayerId(0),
        );
        assert!(
            ability.chosen_players.is_empty(),
            "reach: the fixture must carry no chosen player"
        );
        let mut events = Vec::new();
        let outcome = resolve(&mut state, &ability, &mut events);
        assert!(
            matches!(
                outcome,
                Err(crate::types::ability::EffectError::InvalidParam(_))
            ),
            "a ChosenPlayer binding with no chosen player must fail closed, got {outcome:?}"
        );
        assert!(
            state.delayed_triggers.is_empty(),
            "no delayed trigger may be installed for a malformed binding"
        );
    }

    /// CR 513.2 + CR 603.7a: the parser's symbolic `TurnGate::AfterCreationTurn`
    /// (Kav Landseeker "the end step on your next turn") must be stamped to
    /// `TurnGate::After(creation_turn)` at resolve time, so the runtime matcher
    /// skips the current turn's end step. Revert-to-red: drop the stamp in
    /// `resolve()` and the stored gate stays `AfterCreationTurn` (which the
    /// matcher `debug_assert!`s against — a wrong-timing bug).
    #[test]
    fn after_creation_turn_gate_stamped_to_concrete_floor() {
        use crate::types::ability::TurnGate;
        let mut state = GameState::new_two_player(42);
        state.turn_number = 5;
        let effect_def = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::Draw {
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Controller,
            },
        );
        let ability = ResolvedAbility::new(
            Effect::CreateDelayedTrigger {
                condition: DelayedTriggerCondition::AtNextPhaseForPlayer {
                    phase: Phase::End,
                    player: PlayerId(0),
                    gate: TurnGate::AfterCreationTurn,
                    binding: crate::types::ability::DelayedTriggerPlayerBinding::Controller,
                },
                effect: Box::new(effect_def),
                uses_tracked_set: false,
            },
            vec![],
            ObjectId(5),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).expect("resolve must succeed");
        assert_eq!(state.delayed_triggers.len(), 1);
        assert_eq!(
            state.delayed_triggers[0].condition,
            DelayedTriggerCondition::AtNextPhaseForPlayer {
                phase: Phase::End,
                player: PlayerId(0),
                gate: TurnGate::After(5),
                binding: crate::types::ability::DelayedTriggerPlayerBinding::Controller,
            },
            "AfterCreationTurn must be stamped to After(state.turn_number)"
        );
    }

    #[test]
    fn delayed_parent_target_snapshots_parent_targets() {
        let mut state = GameState::new_two_player(42);
        let vehicle_id = ObjectId(10);
        let effect_def = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::Bounce {
                target: TargetFilter::ParentTarget,
                destination: None,
                selection: BounceSelection::Targeted,
            },
        );
        let ability = ResolvedAbility::new(
            Effect::CreateDelayedTrigger {
                condition: DelayedTriggerCondition::AtNextPhaseForPlayer {
                    phase: Phase::End,
                    player: PlayerId(0),
                    gate: crate::types::ability::TurnGate::None,
                    binding: crate::types::ability::DelayedTriggerPlayerBinding::Controller,
                },
                effect: Box::new(effect_def),
                uses_tracked_set: false,
            },
            vec![TargetRef::Object(vehicle_id)],
            ObjectId(5),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).expect("resolve must succeed");
        assert_eq!(state.delayed_triggers.len(), 1);
        assert_eq!(
            state.delayed_triggers[0].ability.targets,
            vec![TargetRef::Object(vehicle_id)],
            "delayed ParentTarget effects must remember the object from the parent resolution"
        );
    }

    /// CR 603.7c + CR 608.2c: For a MULTI-CLAUSE parent chain, the snapshot must
    /// seed from the flattened ROOT chain, not the tail clause's local `targets`.
    /// The tail clause here carries only slot 0 (`slot0`); slot 1 (`slot1`) lives
    /// on the parent's `sub_ability`. The inner delayed effect references
    /// `ParentTargetSlot { index: 1 }`, which is only reachable via the root
    /// flatten. `flatten_targets_in_chain` walks `sub_ability`, producing
    /// `[slot0, slot1]`.
    ///
    /// Non-vacuity / discrimination: with the old `ability.targets` early-return
    /// the snapshot is `[slot0]` and this assertion FAILS (slot1 absent, the
    /// index-1 anaphor would index out of range). Reverting the fn to that form
    /// makes this test panic — proven by the driver's revert run.
    #[test]
    fn delayed_parent_slot_snapshots_full_root_chain() {
        let mut state = GameState::new_two_player(42);
        let slot0 = ObjectId(10);
        let slot1 = ObjectId(11);

        // Inner delayed effect points at the SECOND declared slot — only present
        // in the flattened root chain, never in the tail clause's local targets.
        let inner_def = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::Bounce {
                target: TargetFilter::ParentTargetSlot { index: 1 },
                destination: None,
                selection: BounceSelection::Targeted,
            },
        );

        // Tail clause (the CreateDelayedTrigger node) carries only slot0 locally.
        let mut ability = ResolvedAbility::new(
            Effect::CreateDelayedTrigger {
                condition: DelayedTriggerCondition::AtNextPhaseForPlayer {
                    phase: Phase::End,
                    player: PlayerId(0),
                    gate: crate::types::ability::TurnGate::None,
                    binding: crate::types::ability::DelayedTriggerPlayerBinding::Controller,
                },
                effect: Box::new(inner_def),
                uses_tracked_set: false,
            },
            vec![TargetRef::Object(slot0)],
            ObjectId(5),
            PlayerId(0),
        );
        // Earlier chain clause holding slot1; flatten_targets_in_chain walks it.
        ability.sub_ability = Some(Box::new(ResolvedAbility::new(
            Effect::Bounce {
                target: TargetFilter::ParentTarget,
                destination: None,
                selection: BounceSelection::Targeted,
            },
            vec![TargetRef::Object(slot1)],
            ObjectId(5),
            PlayerId(0),
        )));

        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).expect("resolve must succeed");
        assert_eq!(state.delayed_triggers.len(), 1);
        assert_eq!(
            state.delayed_triggers[0].ability.targets,
            vec![TargetRef::Object(slot0), TargetRef::Object(slot1)],
            "delayed ParentTargetSlot snapshot must carry the FULL flattened root \
             chain so index-1 anaphors resolve, not just the tail clause's slot"
        );
    }

    /// CR 603.7 + CR 106.3 + CR 608.2h: A delayed trigger whose inner
    /// effect references `ManaSpentToCast{TriggeringSpell, Total}` (the
    /// parser-emitted anaphor for "the amount of mana spent to cast that
    /// spell" — used by Mana Sculpt) must have that leaf snapshotted to a
    /// `Fixed` value at creation time. The snapshot reads
    /// `state.objects[parent.targets[0]].mana_spent_to_cast_amount` via
    /// `resolve_mana_spent_to_cast_metric`, bypassing the standard
    /// TriggeringSpell resolver chain (which keys off
    /// state.current_trigger_event — wrong context at firing time, and
    /// also unset during Mana Sculpt's spell-card resolution).
    #[test]
    fn snapshot_mana_spent_to_cast_triggering_spell_baked_to_fixed() {
        use crate::types::ability::{CastManaObjectScope, CastManaSpentMetric};

        let mut state = GameState::new_two_player(42);
        let spell_id = ObjectId(42);
        // Reuse the fixture from Task 4 to create a spell GameObject, then
        // override mana_spent_to_cast_amount specifically (mana_cost can be
        // anything since this test exercises the ManaSpentToCast path, not
        // ObjectManaValue).
        inject_spell_with_mana_value(&mut state, spell_id, 0);
        state
            .objects
            .get_mut(&spell_id)
            .unwrap()
            .mana_spent_to_cast_amount = 5;

        let delayed_inner = AbilityDefinition::new(
            AbilityKind::Spell,
            mana_colorless_effect(QuantityExpr::Ref {
                qty: QuantityRef::ManaSpentToCast {
                    scope: CastManaObjectScope::TriggeringSpell,
                    metric: CastManaSpentMetric::Total,
                },
            }),
        );
        let ability = ResolvedAbility::new(
            Effect::CreateDelayedTrigger {
                condition: DelayedTriggerCondition::AtNextPhaseForPlayer {
                    phase: Phase::PreCombatMain,
                    player: PlayerId(0),
                    gate: crate::types::ability::TurnGate::None,
                    binding: crate::types::ability::DelayedTriggerPlayerBinding::Controller,
                },
                effect: Box::new(delayed_inner),
                uses_tracked_set: false,
            },
            vec![TargetRef::Object(spell_id)],
            ObjectId(5),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).expect("resolve must succeed");

        let delayed = &state.delayed_triggers[0];
        match &delayed.ability.effect {
            Effect::Mana {
                produced: ManaProduction::Colorless { count },
                ..
            } => {
                assert_eq!(
                    *count,
                    QuantityExpr::Fixed { value: 5 },
                    "ManaSpentToCast{{TriggeringSpell}} must snapshot to Fixed{{5}}"
                );
            }
            other => panic!("expected Mana{{Colorless}}, got {other:?}"),
        }
    }

    /// CR 202.3d + CR 702.102b: a delayed/reflexive "that spell's mana value"
    /// (`ObjectManaValue { Demonstrative }`, no parent target) snapshots from the
    /// `SpellCast` trigger-event context. For a FUSED split spell the frozen value
    /// must be the COMBINED mana value of both halves (Breaking // Entering: front
    /// {U}{B} = 2, back {4}{B}{R} = 6 → 8), not the front half. Reverting the
    /// snapshot to `mana_cost.mana_value_with_x(...)` freezes 2 and this flips.
    #[test]
    fn snapshot_that_spells_mana_value_uses_combined_for_fused_split_spell() {
        use crate::game::scenario::{GameScenario, P0};
        use crate::game::scenario_db::GameScenarioDbExt;

        let db = crate::test_support::shared_card_db();
        let mut sc = GameScenario::new();
        let spell = sc.add_real_card(P0, "Breaking", Zone::Stack, db);
        sc.state.objects.get_mut(&spell).unwrap().fused_split_spell = true;
        let card_id = sc.state.objects[&spell].card_id;
        let mut state = sc.state;
        // "that spell's mana value" resolves from the SpellCast event context.
        state.current_trigger_event = Some(GameEvent::SpellCast {
            card_id,
            controller: PlayerId(0),
            object_id: spell,
            cast_mana_value: None,
            cast_mana_spent: None,
            cast_incarnation: None,
            linked_exile: Vec::new(),
        });

        // Demonstrative "that spell" ref with NO parent target -> event-context path.
        let ability = ResolvedAbility::new(
            Effect::Draw {
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Controller,
            },
            vec![],
            ObjectId(5),
            PlayerId(0),
        );
        let value = snapshot_quantity_ref(
            &QuantityRef::ObjectManaValue {
                scope: ObjectScope::Demonstrative,
            },
            &state,
            &ability,
            None,
        );
        assert_eq!(
            value,
            Some(8),
            "'that spell's mana value' for a fused Breaking // Entering freezes the \
             COMBINED MV 8, not the front half (2)"
        );
    }

    #[test]
    fn sub_ability_parent_dependent_quantity_baked_to_fixed() {
        let mut state = GameState::new_two_player(42);
        let spell_id = ObjectId(42);
        inject_spell_with_mana_value(&mut state, spell_id, 6);

        let mut delayed_inner = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::Draw {
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Controller,
            },
        );
        delayed_inner.sub_ability = Some(Box::new(AbilityDefinition::new(
            AbilityKind::Spell,
            mana_colorless_effect(QuantityExpr::Ref {
                qty: QuantityRef::ObjectManaValue {
                    scope: ObjectScope::Target,
                },
            }),
        )));
        let ability = ResolvedAbility::new(
            Effect::CreateDelayedTrigger {
                condition: DelayedTriggerCondition::AtNextPhaseForPlayer {
                    phase: Phase::PreCombatMain,
                    player: PlayerId(0),
                    gate: crate::types::ability::TurnGate::None,
                    binding: crate::types::ability::DelayedTriggerPlayerBinding::Controller,
                },
                effect: Box::new(delayed_inner),
                uses_tracked_set: false,
            },
            vec![TargetRef::Object(spell_id)],
            ObjectId(5),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).expect("resolve must succeed");

        let sub = state.delayed_triggers[0]
            .ability
            .sub_ability
            .as_deref()
            .expect("sub-ability chain must be preserved");
        let Effect::Mana {
            produced: ManaProduction::Colorless { count },
            ..
        } = &sub.effect
        else {
            panic!("Expected sub Mana effect, got {:?}", sub.effect);
        };
        assert_eq!(
            *count,
            QuantityExpr::Fixed { value: 6 },
            "parent-dependent sub-chain quantities must be snapshotted before the delayed trigger fires"
        );
    }

    /// CR 603.7 + CR 202.3: A delayed trigger whose inner effect references
    /// `ObjectManaValue { CostPaidObject }` (the parser-emitted anaphor for
    /// "that spell's mana value") must have that leaf snapshotted to a
    /// `Fixed` value at creation time. The snapshot reads the parent
    /// ability's targets[0] mana value directly, bypassing the standard
    /// CostPaidObject resolver chain (which is wrong for spell-card
    /// contexts where `cost_paid_object` is unset).
    #[test]
    fn snapshot_object_mana_value_cost_paid_object_baked_to_fixed() {
        let mut state = GameState::new_two_player(42);
        let spell_id = ObjectId(42);
        inject_spell_with_mana_value(&mut state, spell_id, 3);

        let delayed_inner = AbilityDefinition::new(
            AbilityKind::Spell,
            mana_colorless_effect(QuantityExpr::Ref {
                qty: QuantityRef::ObjectManaValue {
                    scope: ObjectScope::CostPaidObject,
                },
            }),
        );
        let ability = ResolvedAbility::new(
            Effect::CreateDelayedTrigger {
                condition: DelayedTriggerCondition::AtNextPhaseForPlayer {
                    phase: Phase::PreCombatMain,
                    player: PlayerId(0),
                    gate: crate::types::ability::TurnGate::None,
                    binding: crate::types::ability::DelayedTriggerPlayerBinding::Controller,
                },
                effect: Box::new(delayed_inner),
                uses_tracked_set: false,
            },
            vec![TargetRef::Object(spell_id)],
            ObjectId(5),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).expect("resolve must succeed");

        // After resolve, the delayed trigger's effect must have its
        // ObjectManaValue{CostPaidObject} leaf rewritten to Fixed{3}.
        let delayed = &state.delayed_triggers[0];
        match &delayed.ability.effect {
            Effect::Mana {
                produced: ManaProduction::Colorless { count },
                ..
            } => {
                assert_eq!(
                    *count,
                    QuantityExpr::Fixed { value: 3 },
                    "delayed trigger's mana count must be snapshotted to Fixed{{3}}"
                );
            }
            other => panic!("expected Mana{{Colorless}}, got {other:?}"),
        }
    }

    /// CR 603.7 + CR 608.2h: The snapshot walker must cover every
    /// quantity-bearing mana-production sibling, including "one color" mana.
    #[test]
    fn snapshot_any_one_color_count_baked_to_fixed() {
        let mut state = GameState::new_two_player(42);
        let spell_id = ObjectId(42);
        inject_spell_with_mana_value(&mut state, spell_id, 4);

        let delayed_inner = AbilityDefinition::new(
            AbilityKind::Spell,
            mana_any_one_color_effect(QuantityExpr::Ref {
                qty: QuantityRef::ObjectManaValue {
                    scope: ObjectScope::CostPaidObject,
                },
            }),
        );
        let ability = ResolvedAbility::new(
            Effect::CreateDelayedTrigger {
                condition: DelayedTriggerCondition::AtNextPhaseForPlayer {
                    phase: Phase::PreCombatMain,
                    player: PlayerId(0),
                    gate: crate::types::ability::TurnGate::None,
                    binding: crate::types::ability::DelayedTriggerPlayerBinding::Controller,
                },
                effect: Box::new(delayed_inner),
                uses_tracked_set: false,
            },
            vec![TargetRef::Object(spell_id)],
            ObjectId(5),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).expect("resolve must succeed");

        let delayed = &state.delayed_triggers[0];
        match &delayed.ability.effect {
            Effect::Mana {
                produced: ManaProduction::AnyOneColor { count, .. },
                ..
            } => {
                assert_eq!(
                    *count,
                    QuantityExpr::Fixed { value: 4 },
                    "AnyOneColor count must be snapshotted to Fixed{{4}}"
                );
            }
            other => panic!("expected Mana{{AnyOneColor}}, got {other:?}"),
        }
    }

    /// CR 603.7 + CR 608.2h: Pump effects carry dynamic quantities inside
    /// `PtValue::Quantity`, not directly as `QuantityExpr`, so they need their
    /// own walker branch.
    #[test]
    fn snapshot_pump_pt_quantity_baked_to_fixed() {
        let mut state = GameState::new_two_player(42);
        let spell_id = ObjectId(42);
        inject_spell_with_mana_value(&mut state, spell_id, 6);

        let delayed_inner = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::Pump {
                power: PtValue::Quantity(QuantityExpr::Ref {
                    qty: QuantityRef::ObjectManaValue {
                        scope: ObjectScope::CostPaidObject,
                    },
                }),
                toughness: PtValue::Quantity(QuantityExpr::Ref {
                    qty: QuantityRef::ObjectManaValue {
                        scope: ObjectScope::Target,
                    },
                }),
                target: TargetFilter::SelfRef,
            },
        );
        let ability = ResolvedAbility::new(
            Effect::CreateDelayedTrigger {
                condition: DelayedTriggerCondition::AtNextPhaseForPlayer {
                    phase: Phase::PreCombatMain,
                    player: PlayerId(0),
                    gate: crate::types::ability::TurnGate::None,
                    binding: crate::types::ability::DelayedTriggerPlayerBinding::Controller,
                },
                effect: Box::new(delayed_inner),
                uses_tracked_set: false,
            },
            vec![TargetRef::Object(spell_id)],
            ObjectId(5),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).expect("resolve must succeed");

        let delayed = &state.delayed_triggers[0];
        match &delayed.ability.effect {
            Effect::Pump {
                power, toughness, ..
            } => {
                assert_eq!(*power, PtValue::Quantity(QuantityExpr::Fixed { value: 6 }));
                assert_eq!(
                    *toughness,
                    PtValue::Quantity(QuantityExpr::Fixed { value: 6 })
                );
            }
            other => panic!("expected Pump, got {other:?}"),
        }
    }

    /// CR 603.7 (defensive): If the parent ability has no Object targets,
    /// the walker leaves the QuantityRef unmodified. At fire time the ref
    /// evaluates against empty targets and returns 0 — same fail-closed
    /// behavior as before the walker existed.
    #[test]
    fn snapshot_no_parent_targets_leaves_ref_intact() {
        let mut state = GameState::new_two_player(42);
        let delayed_inner = AbilityDefinition::new(
            AbilityKind::Spell,
            mana_colorless_effect(QuantityExpr::Ref {
                qty: QuantityRef::ObjectManaValue {
                    scope: ObjectScope::CostPaidObject,
                },
            }),
        );
        let ability = ResolvedAbility::new(
            Effect::CreateDelayedTrigger {
                condition: DelayedTriggerCondition::AtNextPhaseForPlayer {
                    phase: Phase::PreCombatMain,
                    player: PlayerId(0),
                    gate: crate::types::ability::TurnGate::None,
                    binding: crate::types::ability::DelayedTriggerPlayerBinding::Controller,
                },
                effect: Box::new(delayed_inner),
                uses_tracked_set: false,
            },
            vec![], // empty targets
            ObjectId(5),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).expect("resolve must succeed");

        let delayed = &state.delayed_triggers[0];
        match &delayed.ability.effect {
            Effect::Mana {
                produced: ManaProduction::Colorless { count },
                ..
            } => {
                assert!(
                    matches!(
                        count,
                        QuantityExpr::Ref {
                            qty: QuantityRef::ObjectManaValue { .. }
                        }
                    ),
                    "empty parent targets must leave the ref unmodified, got {count:?}"
                );
            }
            other => panic!("expected Mana{{Colorless}}, got {other:?}"),
        }
    }

    /// CR 603.7 (defensive): If the target ObjectId exists in parent.targets
    /// but `state.objects` does NOT contain that id (the spell already left
    /// the game through a weirder replacement), snapshot to Fixed{0} via
    /// the LKI-or-zero fallback chain.
    #[test]
    fn snapshot_target_missing_from_objects_baked_to_zero() {
        let mut state = GameState::new_two_player(42);
        // Do NOT insert an object for spell_id — simulate a missing target.
        let spell_id = ObjectId(999);

        let delayed_inner = AbilityDefinition::new(
            AbilityKind::Spell,
            mana_colorless_effect(QuantityExpr::Ref {
                qty: QuantityRef::ObjectManaValue {
                    scope: ObjectScope::CostPaidObject,
                },
            }),
        );
        let ability = ResolvedAbility::new(
            Effect::CreateDelayedTrigger {
                condition: DelayedTriggerCondition::AtNextPhaseForPlayer {
                    phase: Phase::PreCombatMain,
                    player: PlayerId(0),
                    gate: crate::types::ability::TurnGate::None,
                    binding: crate::types::ability::DelayedTriggerPlayerBinding::Controller,
                },
                effect: Box::new(delayed_inner),
                uses_tracked_set: false,
            },
            vec![TargetRef::Object(spell_id)],
            ObjectId(5),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).expect("resolve must succeed");

        let delayed = &state.delayed_triggers[0];
        match &delayed.ability.effect {
            Effect::Mana {
                produced: ManaProduction::Colorless { count },
                ..
            } => {
                assert_eq!(
                    *count,
                    QuantityExpr::Fixed { value: 0 },
                    "missing object must snapshot to Fixed{{0}}"
                );
            }
            other => panic!("expected Mana{{Colorless}}, got {other:?}"),
        }
    }

    /// CR 603.7: Non-snapshottable QuantityRef leaves (Source-scoped,
    /// Controller, Variable, aggregate refs, etc.) pass through the walker
    /// unmodified. They evaluate against live game state at fire time,
    /// which is the correct semantic.
    #[test]
    fn snapshot_non_snapshottable_ref_passes_through() {
        let mut state = GameState::new_two_player(42);
        let delayed_inner = AbilityDefinition::new(
            AbilityKind::Spell,
            // Source-scoped — refers to the ability source, which persists
            // at fire time. Walker must NOT snapshot.
            mana_colorless_effect(QuantityExpr::Ref {
                qty: QuantityRef::ObjectManaValue {
                    scope: ObjectScope::Source,
                },
            }),
        );
        let ability = ResolvedAbility::new(
            Effect::CreateDelayedTrigger {
                condition: DelayedTriggerCondition::AtNextPhaseForPlayer {
                    phase: Phase::PreCombatMain,
                    player: PlayerId(0),
                    gate: crate::types::ability::TurnGate::None,
                    binding: crate::types::ability::DelayedTriggerPlayerBinding::Controller,
                },
                effect: Box::new(delayed_inner),
                uses_tracked_set: false,
            },
            vec![TargetRef::Object(ObjectId(42))],
            ObjectId(5),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).expect("resolve must succeed");

        let delayed = &state.delayed_triggers[0];
        match &delayed.ability.effect {
            Effect::Mana {
                produced: ManaProduction::Colorless { count },
                ..
            } => {
                assert!(
                    matches!(
                        count,
                        QuantityExpr::Ref {
                            qty: QuantityRef::ObjectManaValue {
                                scope: ObjectScope::Source
                            }
                        }
                    ),
                    "Source-scoped ref must pass through unmodified, got {count:?}"
                );
            }
            other => panic!("expected Mana{{Colorless}}, got {other:?}"),
        }
    }

    /// CR 603.7: Compound QuantityExpr variants (Offset, Multiply, Sum,
    /// etc.) must recurse — the walker snapshots any snapshottable leaves
    /// nested inside. Verifies an Offset(ObjectManaValue{CostPaidObject},
    /// +1) rewrites to Offset(Fixed{N}, +1), not full collapse.
    #[test]
    fn snapshot_compound_expr_recurses() {
        let mut state = GameState::new_two_player(42);
        let spell_id = ObjectId(42);
        inject_spell_with_mana_value(&mut state, spell_id, 2);

        let delayed_inner = AbilityDefinition::new(
            AbilityKind::Spell,
            mana_colorless_effect(QuantityExpr::Offset {
                inner: Box::new(QuantityExpr::Ref {
                    qty: QuantityRef::ObjectManaValue {
                        scope: ObjectScope::CostPaidObject,
                    },
                }),
                offset: 1,
            }),
        );
        let ability = ResolvedAbility::new(
            Effect::CreateDelayedTrigger {
                condition: DelayedTriggerCondition::AtNextPhaseForPlayer {
                    phase: Phase::PreCombatMain,
                    player: PlayerId(0),
                    gate: crate::types::ability::TurnGate::None,
                    binding: crate::types::ability::DelayedTriggerPlayerBinding::Controller,
                },
                effect: Box::new(delayed_inner),
                uses_tracked_set: false,
            },
            vec![TargetRef::Object(spell_id)],
            ObjectId(5),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).expect("resolve must succeed");

        let delayed = &state.delayed_triggers[0];
        match &delayed.ability.effect {
            Effect::Mana {
                produced: ManaProduction::Colorless { count },
                ..
            } => {
                assert_eq!(
                    *count,
                    QuantityExpr::Offset {
                        inner: Box::new(QuantityExpr::Fixed { value: 2 }),
                        offset: 1,
                    },
                    "compound Offset must recurse: inner snapshotted to Fixed{{2}}, outer Offset{{+1}} preserved"
                );
            }
            other => panic!("expected Mana{{Colorless}}, got {other:?}"),
        }
    }

    /// Issue #528: Nine-Lives Familiar — snapshot_parent_dependent_quantities must
    /// freeze CountersOn { Source } inside ChangeZone.enter_with_counters to a Fixed
    /// value from LKI at delayed trigger creation time (before step transition clears
    /// the LKI cache).
    #[test]
    fn snapshot_counters_on_source_in_change_zone_enter_with_counters() {
        use crate::types::game_state::LKISnapshot;
        use std::collections::HashMap;

        let mut state = GameState::new_two_player(42);
        let source_id = ObjectId(7); // Nine-Lives Familiar that just died

        // Populate LKI cache as if the source died with 5 revival counters
        let mut lki_counters = HashMap::new();
        lki_counters.insert(CounterType::Generic("revival".to_string()), 5);
        state.lki_cache.insert(
            source_id,
            LKISnapshot {
                name: "Nine-Lives Familiar".to_string(),
                token_image_ref: None,
                power: (Some(3)).into(),
                toughness: (Some(3)).into(),
                base_power: (Some(3)).into(),
                base_toughness: (Some(3)).into(),
                mana_value: 4,
                controller: PlayerId(0),
                owner: PlayerId(0),
                card_types: vec![],
                subtypes: vec![],
                supertypes: vec![],
                keywords: vec![],
                colors: vec![],
                chosen_attributes: Vec::new(),
                counters: (lki_counters).into(),
                tapped: false,
                is_suspected: false,
                was_prepared: false,
                ring_bearer_of: None,
                attachments: Vec::new(),
                produceable_mana_types: Vec::new(),
                intensity: 0,
            },
        );

        // Set up the trigger event (dies = zone change to graveyard)
        state.current_trigger_event = Some(GameEvent::ZoneChanged {
            object_id: source_id,
            from: Some(Zone::Battlefield),
            to: Zone::Graveyard,
            record: Box::new(crate::types::game_state::ZoneChangeRecord::test_minimal(
                source_id,
                Some(Zone::Battlefield),
                Zone::Graveyard,
            )),
        });

        // Build the delayed trigger inner effect: ChangeZone with enter_with_counters
        // containing ClampMin { Offset { CountersOn { Source, revival }, -1 }, 0 }
        let revival_type = CounterType::Generic("revival".to_string());
        let counter_qty = QuantityExpr::ClampMin {
            inner: Box::new(QuantityExpr::Offset {
                inner: Box::new(QuantityExpr::Ref {
                    qty: QuantityRef::CountersOn {
                        scope: ObjectScope::Source,
                        counter_type: Some(revival_type.clone()),
                    },
                }),
                offset: -1,
            }),
            minimum: 0,
        };

        let delayed_inner = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::ChangeZone {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                origin: Some(Zone::Graveyard),
                destination: Zone::Battlefield,
                target: TargetFilter::ParentTarget,
                owner_library: false,
                enter_transformed: false,
                enters_under: None,
                enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                enters_attacking: false,
                up_to: false,
                enter_with_counters: vec![(revival_type.clone(), counter_qty)],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                enters_modified_if: None,
            },
        );

        let ability = ResolvedAbility::new(
            Effect::CreateDelayedTrigger {
                condition: DelayedTriggerCondition::AtNextPhase { phase: Phase::End },
                effect: Box::new(delayed_inner),
                uses_tracked_set: false,
            },
            vec![],
            source_id, // source_id = the dying creature
            PlayerId(0),
        );

        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).expect("resolve must succeed");

        // Verify the delayed trigger's enter_with_counters was snapshotted:
        // CountersOn(Source) resolved to Fixed(5) from LKI. The outer Offset and
        // ClampMin wrappers are preserved (snapshot only freezes Ref leaves).
        let delayed = &state.delayed_triggers[0];
        match &delayed.ability.effect {
            Effect::ChangeZone {
                enter_with_counters,
                ..
            } => {
                assert_eq!(enter_with_counters.len(), 1);
                let (ct, qty) = &enter_with_counters[0];
                assert_eq!(*ct, revival_type);
                assert_eq!(
                    *qty,
                    QuantityExpr::ClampMin {
                        inner: Box::new(QuantityExpr::Offset {
                            inner: Box::new(QuantityExpr::Fixed { value: 5 }),
                            offset: -1,
                        }),
                        minimum: 0,
                    },
                    "CountersOn(Source) with 5 revival counters in LKI must snapshot to \
                     ClampMin {{ Offset {{ Fixed(5), -1 }}, 0 }}"
                );
            }
            other => panic!("expected ChangeZone, got {other:?}"),
        }
    }

    /// Cluster J3 (delayed-trigger provenance lock-in): Saheeli's "Sacrifice it
    /// at the beginning of the next end step" must bind the specific token
    /// created THIS resolution, not "whatever token was created most recently"
    /// at firing time. The token id is SNAPSHOTTED from `last_created_token_ids`
    /// into `delayed_triggers[0].ability.targets` at `CreateDelayedTrigger`
    /// resolution — before any later token exists.
    ///
    /// CR 603.7c: A delayed triggered ability that refers to information from
    /// its creation event keeps that creation-time binding for later resolution.
    ///
    /// Hostile multi-authority fixture: after the snapshot, a SECOND unrelated
    /// token is created (mutating `last_created_token_ids`). The discriminating
    /// assertion is that the snapshot equals the FIRST token's id — a live
    /// re-read at firing would instead point at the second token. Firing the
    /// stored ability then sacrifices the FIRST token and leaves the second
    /// untouched, confirming the snapshot is what production consumes.
    #[test]
    fn delayed_sacrifice_it_snapshots_first_token_not_later_token() {
        let mut state = GameState::new_two_player(42);

        // The token created by this resolution (Saheeli's 5/5 copy).
        let first_token = crate::game::zones::create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Saheeli Token".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&first_token)
            .unwrap()
            .card_types
            .core_types = vec![crate::types::card_type::CoreType::Creature];
        // CopyTokenOf records the created token id here; the snapshot reads it.
        state.last_created_token_ids = vec![first_token];

        // "Sacrifice it at the beginning of the next end step" — the anaphoric
        // "it" parses to `TargetFilter::LastCreated`.
        let inner = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::Sacrifice {
                target: crate::types::ability::TargetFilter::LastCreated,
                count: QuantityExpr::Fixed { value: 1 }.into(),
                min_count: 0,
            },
        );
        let create = ResolvedAbility::new(
            Effect::CreateDelayedTrigger {
                condition: DelayedTriggerCondition::AtNextPhase { phase: Phase::End },
                effect: Box::new(inner),
                uses_tracked_set: false,
            },
            vec![],
            ObjectId(100), // Saheeli's source id
            PlayerId(0),
        );

        let mut events = Vec::new();
        resolve(&mut state, &create, &mut events).expect("CreateDelayedTrigger resolves");

        // Discriminating assertion: the snapshot captured the FIRST token at
        // creation. A live re-read at firing would instead read the second.
        assert_eq!(
            state.delayed_triggers[0].ability.targets,
            vec![crate::types::ability::TargetRef::Object(first_token)],
            "CR 603.7c: the delayed 'sacrifice it' must snapshot the just-created \
             token's id at creation time"
        );

        // A SECOND, unrelated token is created before the end step fires,
        // mutating `last_created_token_ids`.
        let second_token = crate::game::zones::create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Later Token".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&second_token)
            .unwrap()
            .card_types
            .core_types = vec![crate::types::card_type::CoreType::Creature];
        state.last_created_token_ids = vec![second_token];

        // Fire the stored delayed ability through the effect dispatcher.
        let fired = state.delayed_triggers[0].ability.clone();
        let mut fire_events = Vec::new();
        crate::game::effects::resolve_ability_chain(&mut state, &fired, &mut fire_events, 0)
            .expect("delayed sacrifice resolves");

        assert!(
            state.players[0].graveyard.contains(&first_token),
            "the FIRST (snapshotted) token is sacrificed at the end step"
        );
        assert!(
            state.battlefield.contains(&second_token),
            "the later, unrelated token must survive — the snapshot did not drift to it"
        );
    }

    /// Two just-created tokens for a delayed "sacrifice them" snapshot, plus the
    /// `CreateDelayedTrigger` ability that names them through `LastCreated`.
    fn last_created_sacrifice_fixture(
        condition: DelayedTriggerCondition,
    ) -> (GameState, ResolvedAbility, Vec<ObjectId>) {
        let mut state = GameState::new_two_player(42);
        let mut tokens = Vec::new();
        for (i, name) in ["Copy A", "Copy B"].into_iter().enumerate() {
            let id = crate::game::zones::create_object(
                &mut state,
                CardId(i as u64 + 1),
                PlayerId(0),
                name.to_string(),
                Zone::Battlefield,
            );
            state.objects.get_mut(&id).unwrap().card_types.core_types =
                vec![crate::types::card_type::CoreType::Creature];
            tokens.push(id);
        }
        state.last_created_token_ids = tokens.clone();
        let inner = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::Sacrifice {
                target: crate::types::ability::TargetFilter::LastCreated,
                count: QuantityExpr::Fixed { value: 1 }.into(),
                min_count: 0,
            },
        );
        let create = ResolvedAbility::new(
            Effect::CreateDelayedTrigger {
                condition,
                effect: Box::new(inner),
                uses_tracked_set: false,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        (state, create, tokens)
    }

    #[test]
    fn empty_token_cleanup_keeps_the_independent_delayed_instruction() {
        let (mut state, mut create, later_tokens) =
            last_created_sacrifice_fixture(DelayedTriggerCondition::AtNextPhase {
                phase: Phase::End,
            });
        state.last_created_token_ids.clear();
        let Effect::CreateDelayedTrigger { effect, .. } = &mut create.effect else {
            unreachable!()
        };
        effect.sub_ability = Some(Box::new(AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::GainLife {
                amount: QuantityExpr::Fixed { value: 3 },
                player: TargetFilter::Controller,
            },
        )));

        let mut events = Vec::new();
        resolve(&mut state, &create, &mut events).unwrap();
        let [trigger] = state.delayed_triggers.as_slice() else {
            panic!("the delayed ability must still register");
        };
        let fired = trigger.ability.clone();
        state.last_created_token_ids = later_tokens.clone();
        let life = state.players[0].life;
        crate::game::effects::resolve_ability_chain(&mut state, &fired, &mut events, 0).unwrap();
        assert_eq!(state.players[0].life, life + 3);
        assert!(later_tokens.iter().all(|id| state.battlefield.contains(id)));
    }

    /// CR 603.7c + CR 400.7: the `LastCreated` snapshot records the incarnation of
    /// each referent, so a token that has left the battlefield by the time the
    /// delayed ability resolves is recognised as gone instead of the ability
    /// re-reading the live `last_created_token_ids`.
    #[test]
    fn delayed_last_created_snapshot_pins_each_referent_incarnation() {
        let (mut state, create, tokens) =
            last_created_sacrifice_fixture(DelayedTriggerCondition::AtNextPhase {
                phase: Phase::End,
            });

        let mut events = Vec::new();
        resolve(&mut state, &create, &mut events).expect("CreateDelayedTrigger resolves");

        let stored = &state.delayed_triggers[0].ability;
        assert_eq!(
            stored.targets,
            tokens
                .iter()
                .map(|&id| crate::types::ability::TargetRef::Object(id))
                .collect::<Vec<_>>()
        );
        let expected: Vec<_> = tokens
            .iter()
            .map(|id| {
                crate::types::identifiers::ObjectIncarnationRef::from_object(&state.objects[id])
            })
            .collect();
        assert_eq!(stored.target_incarnations, expected);
    }

    /// CR 603.7c: a delayed trigger whose own condition is the referents' zone
    /// change expects them to have moved, so the snapshot must not pin them
    /// (pinning would make it inert at every firing).
    #[test]
    fn delayed_last_created_snapshot_is_unpinned_when_the_condition_is_the_referents_zone_change() {
        let (mut state, create, tokens) =
            last_created_sacrifice_fixture(DelayedTriggerCondition::WhenDies {
                filter: TargetFilter::ParentTarget,
                lifetime: DelayedTriggerLifetime::Persistent,
            });

        let mut events = Vec::new();
        resolve(&mut state, &create, &mut events).expect("CreateDelayedTrigger resolves");

        let stored = &state.delayed_triggers[0].ability;
        assert_eq!(
            stored.targets,
            tokens
                .iter()
                .map(|&id| crate::types::ability::TargetRef::Object(id))
                .collect::<Vec<_>>(),
            "reach guard: the snapshot still names the just-created tokens"
        );
        assert!(stored.target_incarnations.is_empty());
    }

    /// CR 603.7c + CR 608.2c (issue #5972): plural "those tokens" delayed exile
    /// binds the tracked set with origin `Battlefield`. A token that already
    /// left the battlefield is skipped; the remaining member is exiled.
    #[test]
    fn tracked_set_battlefield_cleanup_skips_departed_token() {
        let mut state = GameState::new_two_player(42);
        let first_token = crate::game::zones::create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Twinflame Token A".to_string(),
            Zone::Battlefield,
        );
        let second_token = crate::game::zones::create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Twinflame Token B".to_string(),
            Zone::Battlefield,
        );
        for token in [first_token, second_token] {
            state.objects.get_mut(&token).unwrap().card_types.core_types =
                vec![crate::types::card_type::CoreType::Creature];
        }

        state
            .tracked_object_sets
            .insert(TrackedSetId(1), vec![first_token, second_token]);
        state.next_tracked_set_id = 2;
        state.chain_tracked_set_id = Some(TrackedSetId(1));

        // One token leaves the battlefield before end-step cleanup fires.
        crate::game::zones::move_to_zone(&mut state, first_token, Zone::Graveyard, &mut Vec::new());

        let delayed = ResolvedAbility::new(
            Effect::ChangeZoneAll {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                origin: Some(Zone::Battlefield),
                destination: Zone::Exile,
                target: TargetFilter::TrackedSet {
                    id: TrackedSetId(1),
                },
                enters_under: None,
                enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                enters_attacking: false,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                library_position: None,
                library_shuffle: Default::default(),
                random_order: false,
                host_restriction: None,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );

        let mut events = Vec::new();
        crate::game::effects::resolve_ability_chain(&mut state, &delayed, &mut events, 0)
            .expect("tracked-set battlefield cleanup resolves");

        assert_eq!(
            state.objects[&first_token].zone,
            Zone::Graveyard,
            "a token that already left the battlefield must not be exiled by cleanup"
        );
        assert_eq!(
            state.objects[&second_token].zone,
            Zone::Exile,
            "the remaining tracked-set token on the battlefield must be exiled"
        );
    }

    /// CR 603.7c + CR 608.2c: the tracked-set upgrade keeps the move's
    /// performer. Synthetic actor: the delayed return is the shape below with a
    /// non-controller subject ("that player returns those cards …").
    #[test]
    fn bind_tracked_set_change_zone_upgrade_keeps_the_actor() {
        let actor = crate::types::ability::LibraryInstructionActor::Player {
            player: TargetFilter::TriggeringPlayer,
        };
        let mut effect = Effect::ChangeZone {
            actor: actor.clone(),
            library_shuffle: Default::default(),
            origin: Some(Zone::Exile),
            destination: Zone::Battlefield,
            target: TargetFilter::TrackedSet {
                id: TrackedSetId(0),
            },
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
        };
        bind_tracked_set_to_effect(&mut effect, TrackedSetId(3));
        match &effect {
            Effect::ChangeZoneAll {
                actor: upgraded,
                target,
                ..
            } => {
                assert_eq!(upgraded, &actor);
                assert_eq!(
                    *target,
                    TargetFilter::TrackedSet {
                        id: TrackedSetId(3)
                    }
                );
            }
            other => panic!("expected ChangeZoneAll, got {other:?}"),
        }
    }

    /// CR 603.7c (issue #5972): binding preserves an explicit Battlefield
    /// origin when upgrading `ChangeZone { TrackedSet }` → `ChangeZoneAll`.
    #[test]
    fn bind_tracked_set_preserves_battlefield_origin_on_change_zone_upgrade() {
        let mut state = GameState::new_two_player(42);
        state
            .tracked_object_sets
            .insert(TrackedSetId(1), vec![ObjectId(10)]);
        state.next_tracked_set_id = 2;

        let effect_def = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::ChangeZone {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                origin: Some(Zone::Battlefield),
                destination: Zone::Exile,
                target: TargetFilter::TrackedSet {
                    id: TrackedSetId(0),
                },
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
        );
        let ability = ResolvedAbility::new(
            Effect::CreateDelayedTrigger {
                condition: DelayedTriggerCondition::AtNextPhase { phase: Phase::End },
                effect: Box::new(effect_def),
                uses_tracked_set: true,
            },
            vec![],
            ObjectId(5),
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).expect("resolve must succeed");

        match &state.delayed_triggers[0].ability.effect {
            Effect::ChangeZoneAll {
                origin,
                destination,
                target,
                ..
            } => {
                assert_eq!(*origin, Some(Zone::Battlefield));
                assert_eq!(*destination, Zone::Exile);
                assert_eq!(
                    *target,
                    TargetFilter::TrackedSet {
                        id: TrackedSetId(1)
                    }
                );
            }
            other => panic!("expected ChangeZoneAll, got {other:?}"),
        }
    }

    // ================================================================ T-U3
    /// T-U3 — `condition_names_referent_zone_change`, exhaustive over the
    /// shipped variants, in BOTH shapes.
    ///
    /// This is the §5.3(b) predicate's contract table. It is a UNIT test and by
    /// construction it CANNOT see placement — it builds pre-bind shapes
    /// directly, so it stays fully green even when the production call site is
    /// misplaced. That blind spot is exactly why T-D1 exists; do not read a
    /// green here as evidence the gate is called in the right place.
    #[test]
    fn t_u3_condition_names_referent_zone_change_contract() {
        use DelayedTriggerCondition as C;

        // ---- (i) PRE-BIND rows: the shapes production actually passes. ----
        assert!(!condition_names_referent_zone_change(&C::AtNextPhase {
            phase: Phase::End
        }));
        assert!(!condition_names_referent_zone_change(
            &C::AtNextPhaseForPlayer {
                phase: Phase::Upkeep,
                player: PlayerId(0),
                gate: Default::default(),
                binding: Default::default(),
            }
        ));

        // The referent's OWN zone change ⇒ no pin.
        assert!(condition_names_referent_zone_change(&C::WhenDies {
            filter: TargetFilter::ParentTarget,
            lifetime: DelayedTriggerLifetime::Persistent
        }));
        assert!(condition_names_referent_zone_change(
            &C::WhenLeavesPlayFiltered {
                filter: TargetFilter::ParentTarget,
                lifetime: DelayedTriggerLifetime::Persistent
            }
        ));
        assert!(condition_names_referent_zone_change(&C::WhenDiesOrExiled {
            filter: TargetFilter::ParentTarget,
            lifetime: DelayedTriggerLifetime::Persistent
        }));
        // The B-R3-2 arm: entry is a zone change too. `zones.rs` bumps the
        // incarnation unconditionally on `to == Battlefield`, so pinning this
        // would make the card a permanent no-op at 100% of firings.
        assert!(condition_names_referent_zone_change(
            &C::WhenEntersBattlefield {
                filter: TargetFilter::ParentTarget,
                lifetime: DelayedTriggerLifetime::Persistent
            }
        ));
        assert!(condition_names_referent_zone_change(&C::WhenLeavesPlay {
            object_id: ObjectId(7)
        }));

        // ANTI-VACUITY HALF: a stub returning `true` for every `WhenDies`
        // passes every row above and fails every row here. `SelfRef` names the
        // SOURCE's departure (Animate Dead's Aura, Golden Guardian's own
        // death), which leaves the REFERENT's expected zone unchanged.
        assert!(!condition_names_referent_zone_change(&C::WhenDies {
            filter: TargetFilter::SelfRef,
            lifetime: DelayedTriggerLifetime::Persistent
        }));
        assert!(!condition_names_referent_zone_change(
            &C::WhenLeavesPlayFiltered {
                filter: TargetFilter::SelfRef,
                lifetime: DelayedTriggerLifetime::Persistent
            }
        ));
        assert!(!condition_names_referent_zone_change(
            &C::WhenEntersBattlefield {
                filter: TargetFilter::SelfRef,
                lifetime: DelayedTriggerLifetime::Persistent
            }
        ));

        // ---- (ii) POST-BIND rows — the anti-vacuity half B-R3-1 requires. ----
        //
        // ⚠️ READ BEFORE "FIXING" ANY OF THESE.
        //
        // These are NOT shapes production passes. They are the shapes the two
        // binders (`bind_tracked_set_to_condition`,
        // `bind_contextual_filter_to_condition`) PRODUCE, and the gate is
        // called at the top of `resolve` — before both — precisely so it never
        // sees them. Their `false` answers are correct only in that light: the
        // anaphor has been erased, so the predicate genuinely cannot recognize
        // the referent any more.
        //
        // Turning any of these into `true` would break every pinned card. If
        // you got here because a pinned card regressed, the bug is the CALL
        // SITE having moved below a binder — see T-D1, which is the test that
        // detects that.
        assert!(!condition_names_referent_zone_change(&C::WhenDies {
            filter: TargetFilter::SpecificObject { id: ObjectId(3) },
            lifetime: DelayedTriggerLifetime::Persistent
        }));
        assert!(!condition_names_referent_zone_change(&C::WhenDies {
            filter: TargetFilter::TrackedSet {
                id: TrackedSetId(1)
            },
            lifetime: DelayedTriggerLifetime::Persistent
        }));
        assert!(!condition_names_referent_zone_change(&C::WhenDies {
            filter: TargetFilter::Any,
            lifetime: DelayedTriggerLifetime::Persistent
        }));
        // Lagrella's post-bind shape.
        assert!(!condition_names_referent_zone_change(
            &C::WhenEntersBattlefield {
                filter: TargetFilter::TrackedSet {
                    id: TrackedSetId(1)
                },
                lifetime: DelayedTriggerLifetime::Persistent
            }
        ));
    }

    // ================================================================ T-U4
    /// T-U4 — `filter_refs_parent_object_anaphor` is genuinely NARROWER than
    /// the shared `filter_refs_parent_target`, in exactly the two intended
    /// arms and identical elsewhere.
    ///
    /// The second half asserts the SHARED function still answers `true` for all
    /// four anaphors — i.e. that it was not modified. Widening or narrowing
    /// `filter_refs_parent_target` is a hard non-goal, and this is its guard.
    #[test]
    fn t_u4_parent_object_anaphor_is_narrower_than_parent_target() {
        use crate::types::ability::filter_refs_parent_target;

        // The two OBJECT anaphors ⇒ true.
        assert!(filter_refs_parent_object_anaphor(
            &TargetFilter::ParentTarget
        ));
        // LOAD-BEARING: this row is what makes T-U3's `stolen uniform`
        // (`ChangesController` + `ParentTargetSlot`) row work, and therefore
        // what makes §5.4(b)'s slot cut safe.
        assert!(filter_refs_parent_object_anaphor(
            &TargetFilter::ParentTargetSlot { index: 1 }
        ));

        // The two PLAYER anaphors ⇒ false. These are the narrowing, and they
        // are why `searing blood` / `touch of moonglove` keep working (CR
        // 608.2h / issue #1582): a controller or owner reference must never be
        // pinned to an OBJECT incarnation.
        assert!(!filter_refs_parent_object_anaphor(
            &TargetFilter::ParentTargetController
        ));
        assert!(!filter_refs_parent_object_anaphor(
            &TargetFilter::ParentTargetOwner
        ));

        // Recursion is preserved through composite filters.
        assert!(filter_refs_parent_object_anaphor(&TargetFilter::Or {
            filters: vec![TargetFilter::SelfRef, TargetFilter::ParentTarget],
        }));

        // T-U4b — the attachment HOST is a DEPENDENCY, not the condition's
        // moving subject. A payload that names the parent only inside
        // `AttachedTo { to: Host { .. } }` must still be pinned (dependency),
        // while a condition naming the same filter must not be read as "the
        // referent moved" (subject), which would suppress the payload pins.
        let mut host_only_typed = crate::types::ability::TypedFilter::creature();
        host_only_typed
            .properties
            .push(crate::types::ability::FilterProp::AttachedTo {
                to: crate::types::ability::AttachmentReferent::Host {
                    filter: Box::new(TargetFilter::ParentTarget),
                },
            });
        let host_only = TargetFilter::Typed(host_only_typed);
        assert!(
            filter_refs_parent_object_anaphor(&host_only),
            "payload pins must still see the host dependency"
        );
        assert!(
            !filter_names_parent_object_subject(&host_only),
            "a host dependency is not the condition's moving subject"
        );
        assert!(
            filter_names_parent_object_subject(&TargetFilter::ParentTarget),
            "a direct referent is still the moving subject"
        );

        // T-U4c — a history relation to an earlier instruction's target follows
        // the attachment host: a dependency the payload pins, never the
        // condition's moving subject. `Source` names the parent in neither role.
        let history_with =
            |subject| {
                TargetFilter::Typed(crate::types::ability::TypedFilter::creature().properties(
                    vec![crate::types::ability::FilterProp::CombatRelation {
                        relation: crate::types::ability::CombatRelation::BlockPairing {
                            direction: crate::types::ability::BlockPairDirection::Either,
                            scope: Some(crate::types::ability::CombatHistoryScope::ThisTurn),
                        },
                        subject,
                    }],
                ))
            };
        let anaphoric = history_with(crate::types::ability::CombatRelationSubject::AnaphoricTarget);
        assert!(
            filter_refs_parent_object_anaphor(&anaphoric),
            "payload pins must see the history dependency"
        );
        assert!(
            !filter_names_parent_object_subject(&anaphoric),
            "a history dependency is not the condition's moving subject"
        );
        // The pin follows the target freeze into `Not` / `AnyOf` properties.
        let relation = crate::types::ability::FilterProp::CombatRelation {
            relation: crate::types::ability::CombatRelation::BlockPairing {
                direction: crate::types::ability::BlockPairDirection::Either,
                scope: Some(crate::types::ability::CombatHistoryScope::ThisTurn),
            },
            subject: crate::types::ability::CombatRelationSubject::AnaphoricTarget,
        };
        let wrapped = |prop| {
            TargetFilter::Typed(
                crate::types::ability::TypedFilter::creature().properties(vec![prop]),
            )
        };
        assert!(
            filter_refs_parent_object_anaphor(&wrapped(crate::types::ability::FilterProp::Not {
                prop: Box::new(relation.clone()),
            })),
            "a negated history dependency is still pinned"
        );
        assert!(
            filter_refs_parent_object_anaphor(&wrapped(crate::types::ability::FilterProp::AnyOf {
                props: vec![crate::types::ability::FilterProp::Token, relation.clone()],
            })),
            "a history dependency inside AnyOf is still pinned"
        );
        assert!(
            !filter_refs_parent_object_anaphor(&wrapped(
                crate::types::ability::FilterProp::AnyOf {
                    props: vec![crate::types::ability::FilterProp::Token],
                }
            )),
            "AnyOf without the relation pins nothing"
        );
        // The wrappers carry `HostRelation` unchanged: a nested history or
        // attachment-host dependency is still never the condition's moving
        // subject, and a nested player-only reference still names no object.
        assert!(
            !filter_names_parent_object_subject(&wrapped(crate::types::ability::FilterProp::Not {
                prop: Box::new(relation.clone()),
            })),
            "a negated history dependency is not the moving subject"
        );
        assert!(
            !filter_names_parent_object_subject(&wrapped(
                crate::types::ability::FilterProp::AnyOf {
                    props: vec![crate::types::ability::FilterProp::Token, relation],
                }
            )),
            "a history dependency inside AnyOf is not the moving subject"
        );
        let nested_host = wrapped(crate::types::ability::FilterProp::Not {
            prop: Box::new(crate::types::ability::FilterProp::AttachedTo {
                to: crate::types::ability::AttachmentReferent::Host {
                    filter: Box::new(TargetFilter::ParentTarget),
                },
            }),
        });
        assert!(
            filter_refs_parent_object_anaphor(&nested_host),
            "a negated host dependency is still pinned"
        );
        assert!(
            !filter_names_parent_object_subject(&nested_host),
            "a negated host dependency is not the moving subject"
        );
        for player_only in [
            TargetFilter::ParentTargetController,
            TargetFilter::ParentTargetOwner,
        ] {
            let nested_player = wrapped(crate::types::ability::FilterProp::AnyOf {
                props: vec![crate::types::ability::FilterProp::Not {
                    prop: Box::new(crate::types::ability::FilterProp::DistinctFrom {
                        reference: Box::new(player_only),
                    }),
                }],
            });
            assert!(
                !filter_refs_parent_object_anaphor(&nested_player),
                "a nested player-only reference names no object"
            );
            assert!(!filter_names_parent_object_subject(&nested_player));
        }
        let source = history_with(crate::types::ability::CombatRelationSubject::Source);
        assert!(
            !filter_refs_parent_object_anaphor(&source),
            "a source-subject relation names no parent object"
        );

        // ---- The shared function was NOT modified: all four still true. ----
        assert!(filter_refs_parent_target(&TargetFilter::ParentTarget));
        assert!(filter_refs_parent_target(&TargetFilter::ParentTargetSlot {
            index: 1
        }));
        assert!(filter_refs_parent_target(
            &TargetFilter::ParentTargetController
        ));
        assert!(filter_refs_parent_target(&TargetFilter::ParentTargetOwner));
    }

    // ================================================================ T-U5
    /// T-U5 — `trigger_names_referent_zone_change`: the anaphor-first two-step
    /// order, and the deliberate SAFE DEFAULT.
    #[test]
    fn t_u5_trigger_names_referent_zone_change_two_step_order() {
        use crate::types::triggers::TriggerMode;

        // Step 1 short-circuits: no referent named ⇒ the mode is never
        // consulted. Without this ordering every `SpellCast` delayed trigger
        // would be classified on its mode alone.
        let bare = TriggerDefinition::new(TriggerMode::SpellCast);
        assert!(!trigger_names_referent_zone_change(&bare));

        // Allowlisted modes: the referent is named, but the event provably
        // leaves it where it is. `DamageDone` is the `long river lurker` /
        // `niko aris` shape; `Attacks` is the `okoye` shape.
        let mut damage = TriggerDefinition::new(TriggerMode::DamageDone);
        damage.valid_source = Some(TargetFilter::ParentTarget);
        assert!(!trigger_names_referent_zone_change(&damage));

        let mut attacks = TriggerDefinition::new(TriggerMode::Attacks);
        attacks.valid_card = Some(TargetFilter::ParentTarget);
        assert!(!trigger_names_referent_zone_change(&attacks));

        // Genuine zone-change modes naming the referent ⇒ true.
        let mut changes_zone = TriggerDefinition::new(TriggerMode::ChangesZone);
        changes_zone.valid_card = Some(TargetFilter::ParentTarget);
        assert!(trigger_names_referent_zone_change(&changes_zone));

        let mut leaves = TriggerDefinition::new(TriggerMode::LeavesBattlefield);
        leaves.valid_card = Some(TargetFilter::ParentTarget);
        assert!(trigger_names_referent_zone_change(&leaves));

        // Anti-vacuity: same mode, SelfRef referent ⇒ false.
        let mut leaves_self = TriggerDefinition::new(TriggerMode::LeavesBattlefield);
        leaves_self.valid_card = Some(TargetFilter::SelfRef);
        assert!(!trigger_names_referent_zone_change(&leaves_self));

        // The `stolen uniform` shape — the slot anaphor is recognized in step 1
        // and `ChangesController` is not allowlisted in step 2.
        let mut stolen = TriggerDefinition::new(TriggerMode::ChangesController {
            side: crate::types::triggers::ControlChangeSide::Loses,
        });
        stolen.valid_card = Some(TargetFilter::ParentTargetSlot { index: 1 });
        assert!(trigger_names_referent_zone_change(&stolen));

        // THE SAFE DEFAULT, asserted explicitly rather than left implicit: an
        // unrecognized mode naming the referent WITHHOLDS the pin. That is a
        // deliberate trade — `mode_provably_leaves_referent_in_place` uses a
        // closed allowlist with `_ => false`, so a mode nobody has classified
        // fails safe. If a future card needs its mode pinned, extend the
        // allowlist AND this row together.
        let mut unclassified = TriggerDefinition::new(TriggerMode::Cycled);
        unclassified.valid_card = Some(TargetFilter::ParentTarget);
        assert!(trigger_names_referent_zone_change(&unclassified));
    }

    // ================================================================ T-U6
    /// T-U6 — the slot renumbering carve-out, demonstrated rather than
    /// asserted.
    ///
    /// Assertion (3) is the failure mode §5.5(b)'s carve-out prevents: handing
    /// a pin-FILTERED list to `effect_object_targets`, whose
    /// `ParentTargetSlot { index }` arm indexes POSITIONALLY, silently
    /// renumbers the slots. Delete the `matches!(filter, ParentTargetSlot{..})`
    /// carve-out from the guarded handlers and assertion (3)'s behavior becomes
    /// the shipped path.
    ///
    /// The real-card population for a pinned slot filter is **0 today** —
    /// `stolen uniform` is denied a pin by §5.3(b), which T-U3's
    /// `ChangesController` row asserts. The carve-out exists so that a FUTURE
    /// pinned slot card cannot be silently renumbered by this plan's own
    /// substitution. Non-vacuous by construction: it needs no card, no
    /// pin-stamping path and no `ChangesController` fixture.
    #[test]
    fn t_u6_slot_filter_must_not_be_handed_a_pin_filtered_list() {
        use crate::game::effects::effect_object_targets;

        let mut state = GameState::new_two_player(42);
        let a = crate::game::zones::create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "A".to_string(),
            crate::types::zones::Zone::Battlefield,
        );
        let b = crate::game::zones::create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "B".to_string(),
            crate::types::zones::Zone::Battlefield,
        );

        let mut ability = ResolvedAbility::new(
            Effect::unimplemented("t_u6_slot_carve_out", "unit fixture"),
            vec![TargetRef::Object(a), TargetRef::Object(b)],
            ObjectId(999),
            PlayerId(0),
        );
        // A is pinned at a STALE epoch, B at its live one.
        ability.target_incarnations = vec![
            crate::types::identifiers::ObjectIncarnationRef {
                object_id: a,
                incarnation: state.objects[&a].incarnation + 1,
            },
            crate::types::identifiers::ObjectIncarnationRef {
                object_id: b,
                incarnation: state.objects[&b].incarnation,
            },
        ];

        let slot1 = TargetFilter::ParentTargetSlot { index: 1 };

        // (1) The declared slot resolves correctly from the RAW list.
        assert_eq!(
            effect_object_targets(&slot1, &ability.targets),
            vec![b],
            "slot 1 of the raw list is B"
        );

        // (2) The pin filter drops the stale referent.
        assert_eq!(
            ability.live_object_targets(&state),
            vec![TargetRef::Object(b)],
            "A is stale and must be dropped"
        );

        // (3) THE DEFECT: the filtered list has only one element, so slot 1 no
        //     longer exists — the live referent B has been renumbered out of
        //     existence. This is why the carve-out passes the RAW list for
        //     `ParentTargetSlot` shapes.
        assert_eq!(
            effect_object_targets(&slot1, &ability.live_object_targets(&state)),
            Vec::<ObjectId>::new(),
            "filtering BEFORE a positional index silently renumbers the slots — \
             the carve-out exists to prevent exactly this"
        );
    }

    fn event_context_amount() -> QuantityExpr {
        QuantityExpr::Ref {
            qty: QuantityRef::EventContextAmount,
        }
    }

    /// "reveal cards from the top of your library until you reveal <count>
    /// creature cards, put all creature cards revealed this way onto the
    /// battlefield" — Synthetic Destiny's delayed payload root.
    fn reveal_until_creature_cards(count: QuantityExpr) -> Effect {
        Effect::RevealUntil {
            player: TargetFilter::Controller,
            filter: TargetFilter::Typed(crate::types::ability::TypedFilter::creature()),
            count,
            matched_disposition: crate::types::ability::RevealUntilDisposition::KeepEach,
            kept_destination: Zone::Battlefield,
            rest_destination: Zone::Library,
            rest_order: crate::types::ability::DigRestOrder::Preserve,
            enter_tapped: crate::types::zones::EtbTapState::Unspecified,
            enters_attacking: false,
            kept_optional_to: None,
            enters_under: None,
            kept_destination_if: None,
        }
    }

    fn reveal_until_count(effect: &Effect) -> &QuantityExpr {
        let Effect::RevealUntil { count, .. } = effect else {
            panic!("expected RevealUntil, got {effect:?}");
        };
        count
    }

    fn draw_count(effect: &Effect) -> &QuantityExpr {
        let Effect::Draw { count, .. } = effect else {
            panic!("expected Draw, got {effect:?}");
        };
        count
    }

    /// Resolve a `CreateDelayedTrigger` under `condition` whose payload is
    /// `inner`, with the creating resolution's `last_effect_count` set.
    fn create_delayed_with_last_count(
        state: &mut GameState,
        condition: DelayedTriggerCondition,
        inner: AbilityDefinition,
        targets: Vec<TargetRef>,
        last_effect_count: Option<i32>,
    ) {
        state.last_effect_count = last_effect_count;
        let ability = ResolvedAbility::new(
            Effect::CreateDelayedTrigger {
                condition,
                effect: Box::new(inner),
                uses_tracked_set: false,
            },
            targets,
            ObjectId(5),
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve(state, &ability, &mut events).expect("CreateDelayedTrigger resolves");
        assert_eq!(
            state.delayed_triggers.len(),
            1,
            "reach guard: the delayed trigger is installed"
        );
    }

    /// CR 603.7a + CR 608.2c + CR 608.2h (T-U1): a phase-delayed payload's FIRST
    /// instruction reading "that many" (Synthetic Destiny's reveal count) is the
    /// amount the creating resolution determined — frozen at creation, because
    /// the end-step resolution has lost `last_effect_count`. The parent has no
    /// targets, so the freeze must not depend on `ability.targets`.
    /// (T-U1b) A determined zero (Synthetic Destiny exiling no creatures) is frozen
    /// too: the payload names the amount the creating resolution determined, never
    /// whatever the end-step resolution's cascade would find.
    #[test]
    fn phase_delayed_first_instruction_that_many_freezes_creation_count() {
        for (last, expected) in [
            (Some(3), QuantityExpr::Fixed { value: 3 }),
            (Some(0), QuantityExpr::Fixed { value: 0 }),
        ] {
            let mut state = GameState::new_two_player(42);
            create_delayed_with_last_count(
                &mut state,
                DelayedTriggerCondition::AtNextPhase { phase: Phase::End },
                AbilityDefinition::new(
                    AbilityKind::Spell,
                    reveal_until_creature_cards(event_context_amount()),
                ),
                vec![],
                last,
            );
            assert_eq!(
                *reveal_until_count(&state.delayed_triggers[0].ability.effect),
                expected,
                "creation-time count {last:?}: a determined count, zero included, is \
                 frozen into RevealUntil.count"
            );
        }
    }

    /// CR 603.7a + CR 615.5 (T-U1c): Sacred Boon / Scars of the Veteran — "At the
    /// beginning of the next end step, put a +0/+1 counter on that creature for each
    /// 1 damage prevented this way." The phase-delayed root's `EventContextAmount`
    /// names an amount determined AFTER creation (the prevention happens later), so
    /// a creating resolution with no determined amount must leave it live rather
    /// than bake `Fixed { 0 }`.
    #[test]
    fn phase_delayed_first_instruction_amount_undetermined_at_creation_stays_live() {
        let mut state = GameState::new_two_player(42);
        let creature = crate::game::zones::create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Sacred Boon target".to_string(),
            Zone::Battlefield,
        );
        create_delayed_with_last_count(
            &mut state,
            DelayedTriggerCondition::AtNextPhase { phase: Phase::End },
            AbilityDefinition::new(
                AbilityKind::Spell,
                Effect::PutCounter {
                    counter_type: CounterType::PowerToughness {
                        power: 0,
                        toughness: 1,
                    },
                    count: event_context_amount(),
                    target: TargetFilter::ParentTarget,
                },
            ),
            vec![TargetRef::Object(creature)],
            None,
        );

        let delayed = &state.delayed_triggers[0].ability;
        assert_eq!(
            delayed.targets,
            vec![TargetRef::Object(creature)],
            "reach guard: the creation-time parent target is snapshotted"
        );
        let Effect::PutCounter { count, .. } = &delayed.effect else {
            panic!("expected PutCounter, got {:?}", delayed.effect);
        };
        assert_eq!(
            *count,
            event_context_amount(),
            "an amount determined after creation (damage prevented this way) is read live"
        );
    }

    /// CR 603.7a (T-U2): an event-delayed trigger reads "that many" from the
    /// event that fires it, so the root's `EventContextAmount` stays live. The
    /// paired sub-ability `ObjectManaValue { Target }` proves the walker ran
    /// (it is baked to the parent target's mana value).
    #[test]
    fn event_delayed_that_many_stays_live() {
        let mut state = GameState::new_two_player(42);
        let spell_id = ObjectId(42);
        inject_spell_with_mana_value(&mut state, spell_id, 6);
        let mut inner = AbilityDefinition::new(
            AbilityKind::Spell,
            reveal_until_creature_cards(event_context_amount()),
        );
        inner.sub_ability = Some(Box::new(AbilityDefinition::new(
            AbilityKind::Spell,
            mana_colorless_effect(QuantityExpr::Ref {
                qty: QuantityRef::ObjectManaValue {
                    scope: ObjectScope::Target,
                },
            }),
        )));
        create_delayed_with_last_count(
            &mut state,
            DelayedTriggerCondition::WheneverEvent {
                trigger: Box::new(TriggerDefinition::new(TriggerMode::DamageDone)),
                expiry: crate::types::ability::WheneverEventExpiry::EndOfTurn,
            },
            inner,
            vec![TargetRef::Object(spell_id)],
            Some(3),
        );

        let delayed = &state.delayed_triggers[0].ability;
        assert_eq!(
            *reveal_until_count(&delayed.effect),
            event_context_amount(),
            "an event-delayed payload reads its firing event's amount"
        );
        let sub = delayed.sub_ability.as_deref().expect("sub-ability kept");
        let Effect::Mana {
            produced: ManaProduction::Colorless { count },
            ..
        } = &sub.effect
        else {
            panic!("expected sub Mana effect, got {:?}", sub.effect);
        };
        assert_eq!(
            *count,
            QuantityExpr::Fixed { value: 6 },
            "reach guard: the walker baked the parent-target leaf"
        );
    }

    /// CR 603.7a + CR 603.10a (T-U3): a phase-delayed trigger created under a
    /// battlefield departure answers "that many" from the creation lookback
    /// event at fire time, so its `EventContextAmount` stays live.
    #[test]
    fn departure_created_phase_delayed_that_many_stays_live() {
        let mut state = GameState::new_two_player(42);
        state.current_trigger_event = Some(GameEvent::ZoneChanged {
            object_id: ObjectId(9),
            from: Some(Zone::Battlefield),
            to: Zone::Graveyard,
            record: Box::new(crate::types::game_state::ZoneChangeRecord::test_minimal(
                ObjectId(9),
                Some(Zone::Battlefield),
                Zone::Graveyard,
            )),
        });
        create_delayed_with_last_count(
            &mut state,
            DelayedTriggerCondition::AtNextPhase { phase: Phase::End },
            AbilityDefinition::new(
                AbilityKind::Spell,
                Effect::PutCounter {
                    counter_type: CounterType::Plus1Plus1,
                    count: event_context_amount(),
                    target: TargetFilter::Controller,
                },
            ),
            vec![],
            Some(3),
        );

        let delayed = &state.delayed_triggers[0].ability;
        assert!(
            delayed.context.creation_lookback_event.is_some(),
            "reach guard: the departure is carried as the creation lookback event"
        );
        let Effect::PutCounter { count, .. } = &delayed.effect else {
            panic!("expected PutCounter, got {:?}", delayed.effect);
        };
        assert_eq!(
            *count,
            event_context_amount(),
            "a departure-created payload answers from the lookback event, not the creation count"
        );
    }

    fn draw_that_many() -> AbilityDefinition {
        AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::Draw {
                count: event_context_amount(),
                target: TargetFilter::Controller,
            },
        )
    }

    /// "Mill that many" — a count-producing first payload instruction.
    fn mill_that_many() -> AbilityDefinition {
        AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::Mill {
                count: event_context_amount(),
                target: TargetFilter::Controller,
                destination: Zone::Graveyard,
                position: crate::types::ability::LibraryPosition::Top,
            },
        )
    }

    fn assert_root_mill_frozen(delayed: &ResolvedAbility) {
        let Effect::Mill { count, .. } = &delayed.effect else {
            panic!("expected Mill root, got {:?}", delayed.effect);
        };
        assert_eq!(
            *count,
            QuantityExpr::Fixed { value: 3 },
            "reach guard: the first instruction is frozen to the creation count"
        );
    }

    /// CR 608.2c (T-U5): only the payload's FIRST instruction receives the
    /// creation-time amount. A later instruction's "that many" names a
    /// preceding payload instruction's result, so it stays live.
    #[test]
    fn phase_delayed_later_instruction_that_many_stays_live() {
        let mut state = GameState::new_two_player(42);
        let mut inner = mill_that_many();
        inner.sub_ability = Some(Box::new(draw_that_many()));
        create_delayed_with_last_count(
            &mut state,
            DelayedTriggerCondition::AtNextPhase { phase: Phase::End },
            inner,
            vec![],
            Some(3),
        );

        let delayed = &state.delayed_triggers[0].ability;
        assert_root_mill_frozen(delayed);
        let sub = delayed.sub_ability.as_deref().expect("sub-ability kept");
        assert_eq!(
            *draw_count(&sub.effect),
            event_context_amount(),
            "a later instruction's \"that many\" stays live"
        );
    }

    /// CR 608.2c (T-U5b): an "Otherwise" branch runs IN PLACE of the first
    /// instruction, so it receives the creation-time amount too; the else
    /// branch's own later instruction stays live.
    #[test]
    fn phase_delayed_first_instruction_else_branch_freezes_creation_count() {
        let mut state = GameState::new_two_player(42);
        let mut inner = mill_that_many();
        let mut otherwise = draw_that_many();
        otherwise.sub_ability = Some(Box::new(draw_that_many()));
        inner.else_ability = Some(Box::new(otherwise));
        create_delayed_with_last_count(
            &mut state,
            DelayedTriggerCondition::AtNextPhase { phase: Phase::End },
            inner,
            vec![],
            Some(3),
        );

        let delayed = &state.delayed_triggers[0].ability;
        assert_root_mill_frozen(delayed);
        let otherwise = delayed.else_ability.as_deref().expect("else kept");
        assert_eq!(
            *draw_count(&otherwise.effect),
            QuantityExpr::Fixed { value: 3 },
            "the else branch runs in place of the first instruction"
        );
        let otherwise_sub = otherwise.sub_ability.as_deref().expect("else sub kept");
        assert_eq!(
            *draw_count(&otherwise_sub.effect),
            event_context_amount(),
            "the else branch's later instruction stays live"
        );
    }
}

/// CR 603.7c + CR 608.2k + CR 701.3a: P15(c) — a phase-delayed payload whose
/// mass population hosts on `TriggeringSource` is DETECTED, SNAPSHOTTED and
/// REBOUND to `ParentTarget` (R4-002: without the binder arm it was
/// detected-but-unbound).
#[cfg(test)]
mod attached_set_delayed_tests {
    use super::*;
    use crate::game::zones::create_object;
    use crate::types::ability::{
        AttachmentReferent, FilterProp, ResolvedAbility, TargetFilter, TargetRef, TypedFilter,
    };
    use crate::types::card_type::CoreType;
    use crate::types::events::GameEvent;
    use crate::types::game_state::GameState;
    use crate::types::identifiers::{CardId, ObjectId};
    use crate::types::player::PlayerId;
    use crate::types::zones::Zone;

    fn attacker(state: &mut GameState, owner: PlayerId) -> ObjectId {
        let id = create_object(
            state,
            CardId(state.next_object_id),
            owner,
            "Attacker".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&id)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);
        id
    }

    fn payload_population() -> TargetFilter {
        TargetFilter::Typed(TypedFilter {
            properties: vec![FilterProp::AttachedTo {
                to: AttachmentReferent::Host {
                    filter: Box::new(TargetFilter::TriggeringSource),
                },
            }],
            ..TypedFilter::default()
        })
    }

    #[test]
    fn p15c_delayed_mass_payload_is_detected_snapshotted_and_rebound() {
        let mut state = GameState::new_two_player(42);
        let attacker = attacker(&mut state, PlayerId(1));
        state.current_trigger_event = Some(GameEvent::AttackersDeclared {
            attacker_ids: vec![attacker],
            defending_player: PlayerId(0),
            attacks: vec![],
            declaration_records: vec![],
        });
        // The shape the delayed-trigger creation hands the binder: the CREATED
        // delayed ability whose effect is the mass payload (its `AtNextPhase`
        // provenance lives on the `DelayedTrigger` record, not in the effect).
        let mut ability = ResolvedAbility::new(
            Effect::DestroyAll {
                target: payload_population(),
                cant_regenerate: false,
            },
            vec![],
            attacker,
            PlayerId(0),
        );

        // (1) DETECTED: the event-subject walker sees the host's inner anaphor.
        assert_eq!(
            super::super::effect_event_subject_anaphor(&ability.effect),
            Some(&TargetFilter::TriggeringSource)
        );

        // (2) SNAPSHOTTED + (3) REBOUND by the one binder pass.
        bind_event_subject_nodes(&mut ability, &state, attacker, None);
        assert!(
            ability.targets.contains(&TargetRef::Object(attacker)),
            "the creation snapshot records the event subject: {:?}",
            ability.targets
        );
        assert!(
            !ability.target_incarnations.is_empty(),
            "the creation snapshot pins the incarnation"
        );
        let target = match &ability.effect {
            Effect::DestroyAll { target, .. } => target,
            other => panic!("expected DestroyAll, got {other:?}"),
        };
        let TargetFilter::Typed(typed) = target else {
            panic!("the enclosing Typed structure is preserved, got {target:?}");
        };
        assert!(
            matches!(
                &typed.properties[0],
                FilterProp::AttachedTo {
                    to: AttachmentReferent::Host { filter }
                } if **filter == TargetFilter::ParentTarget
            ),
            "the host leaf is REBOUND to ParentTarget, got {:?}",
            typed.properties[0]
        );
    }

    /// Hostile: an explicit `Host { Typed(Creature) }` payload names no event
    /// subject, so the detector declines and the binder leaves it untouched.
    #[test]
    fn p15c_typed_host_payload_is_not_an_event_subject() {
        let mut state = GameState::new_two_player(42);
        let attacker = attacker(&mut state, PlayerId(1));
        state.current_trigger_event = Some(GameEvent::AttackersDeclared {
            attacker_ids: vec![attacker],
            defending_player: PlayerId(0),
            attacks: vec![],
            declaration_records: vec![],
        });
        let population = TargetFilter::Typed(TypedFilter {
            properties: vec![FilterProp::AttachedTo {
                to: AttachmentReferent::Host {
                    filter: Box::new(TargetFilter::Typed(TypedFilter::creature())),
                },
            }],
            ..TypedFilter::default()
        });
        let mut ability = ResolvedAbility::new(
            Effect::DestroyAll {
                target: population,
                cant_regenerate: false,
            },
            vec![],
            attacker,
            PlayerId(0),
        );
        assert_eq!(
            super::super::effect_event_subject_anaphor(&ability.effect),
            None
        );
        bind_event_subject_nodes(&mut ability, &state, attacker, None);
        assert!(ability.targets.is_empty());
    }

    fn fortune_attacks_with_prior_set() -> (GameState, ResolvedAbility, TrackedSetId) {
        let parsed = crate::parser::oracle::parse_oracle_text(
            "When Fortune enters, scry 2.\nWhenever Fortune attacks while saddled, at end of combat, exile it and up to one creature that saddled it this turn, then return those cards to the battlefield under their owner's control.\nSaddle 1",
            "Fortune, Loyal Steed",
            &[],
            &["Creature".to_string()],
            &["Horse".to_string(), "Mount".to_string()],
        );
        let execute = parsed.triggers[1]
            .execute
            .as_ref()
            .expect("Fortune's attack trigger");
        let Effect::CreateDelayedTrigger {
            effect: payload, ..
        } = &*execute.effect
        else {
            panic!(
                "expected the end-of-combat delayed trigger, got {:?}",
                execute.effect
            );
        };
        assert!(
            matches!(
                &*payload.effect,
                Effect::ChangeZone {
                    destination: Zone::Exile,
                    target: TargetFilter::ParentTarget,
                    ..
                }
            ),
            "reach: the payload head is the singular source exile: {:?}",
            payload.effect
        );

        let mut state = GameState::new_two_player(42);
        let foreign = crate::game::zones::create_object(
            &mut state,
            CardId(7),
            PlayerId(1),
            "Unrelated card".to_string(),
            Zone::Exile,
        );
        let foreign_set = TrackedSetId(1);
        state.tracked_object_sets.insert(foreign_set, vec![foreign]);
        state.next_tracked_set_id = 2;
        // The creating resolution published nothing: the foreign set is only
        // the globally latest one, never a publisher of this resolution.
        state.chain_tracked_set_id = None;

        let fortune = attacker(&mut state, PlayerId(0));
        state.current_trigger_event = Some(GameEvent::AttackersDeclared {
            attacker_ids: vec![fortune],
            defending_player: PlayerId(1),
            attacks: vec![],
            declaration_records: vec![],
        });
        let ability = ResolvedAbility::new((*execute.effect).clone(), vec![], fortune, PlayerId(0));
        (state, ability, foreign_set)
    }

    #[test]
    fn singular_source_anaphor_does_not_absorb_an_unrelated_tracked_set() {
        let (mut state, ability, foreign_set) = fortune_attacks_with_prior_set();
        assert!(matches!(
            ability.effect,
            Effect::CreateDelayedTrigger {
                uses_tracked_set: false,
                ..
            }
        ));
        let foreign = state.tracked_object_sets[&foreign_set][0];
        resolve(&mut state, &ability, &mut Vec::new()).unwrap();
        let delayed = &state.delayed_triggers[0].ability;
        assert!(matches!(
            delayed.effect,
            Effect::ChangeZone {
                destination: Zone::Exile,
                target: TargetFilter::ParentTarget,
                ..
            }
        ));
        assert_eq!(delayed.targets, [TargetRef::Object(ability.source_id)]);
        assert_ne!(ability.source_id, foreign);
    }

    #[test]
    fn legacy_singular_parent_target_with_set_demand_keeps_its_source_filter() {
        let (mut state, mut ability, foreign_set) = fortune_attacks_with_prior_set();
        let Effect::CreateDelayedTrigger {
            uses_tracked_set, ..
        } = &mut ability.effect
        else {
            panic!("expected Fortune's installer")
        };
        *uses_tracked_set = true;
        resolve(&mut state, &ability, &mut Vec::new()).unwrap();

        let delayed = state.delayed_triggers[0].ability.clone();
        let Effect::ChangeZoneAll {
            destination,
            target,
            ..
        } = &delayed.effect
        else {
            panic!(
                "expected the payload's zone-move head, got {:?}",
                delayed.effect
            );
        };
        assert_eq!(*destination, Zone::Exile);
        assert!(
            matches!(
                target,
                TargetFilter::TrackedSetFiltered { id, filter, .. }
                    if *id == foreign_set
                        && matches!(filter.as_ref(), TargetFilter::ParentTarget)
            ),
            "the singular source anaphor keeps its source filter; it must not \
             become the whole unrelated set: {target:?}"
        );
    }

    /// CR 608.2c + CR 603.7c: a delayed payload that NAMES the published set
    /// ("Return them", Golden Argosy) binds the creating resolution's OWN
    /// publication even when that publication is EMPTY. An empty population is
    /// still the referent the card text names; falling back to an older
    /// nonempty set would return unrelated exiled cards at the end step.
    ///
    /// Revert probe: drop the `payload_names_tracked_set` branch in `resolve`
    /// and the installed trigger binds `foreign_set` (the latest nonempty set)
    /// instead of the fresh empty chain set.
    #[test]
    fn plural_tracked_set_payload_binds_a_fresh_empty_chain_set() {
        let parsed = crate::parser::oracle::parse_oracle_text(
            "Whenever Golden Argosy attacks, exile each creature that crewed it this turn. Return them to the battlefield tapped under their owner's control at the beginning of the next end step.\nCrew 1",
            "Golden Argosy",
            &[],
            &["Artifact".to_string()],
            &["Vehicle".to_string()],
        );
        let execute = parsed.triggers[0]
            .execute
            .as_ref()
            .expect("Golden Argosy's attack trigger");
        let delayed_def = execute
            .sub_ability
            .as_deref()
            .expect("the end-step delayed return follows the exile");
        let Effect::CreateDelayedTrigger {
            uses_tracked_set, ..
        } = &*delayed_def.effect
        else {
            panic!(
                "expected the end-step delayed trigger, got {:?}",
                delayed_def.effect
            );
        };
        assert!(*uses_tracked_set, "the payload reads the published set");

        let mut state = GameState::new_two_player(42);
        let unrelated = create_object(
            &mut state,
            CardId(7),
            PlayerId(1),
            "Unrelated card".to_string(),
            Zone::Exile,
        );
        let foreign_set = TrackedSetId(1);
        state
            .tracked_object_sets
            .insert(foreign_set, vec![unrelated]);
        // The creating resolution exiled no crewing creatures this turn: a
        // FRESH EMPTY set is its publication.
        let empty_chain_set = TrackedSetId(2);
        state
            .tracked_object_sets
            .insert(empty_chain_set, Vec::new());
        state.next_tracked_set_id = 3;
        state.chain_tracked_set_id = Some(empty_chain_set);
        // Reach guard: the latest-nonempty fallback would pick this set, so the
        // binding assertion below is not vacuous.
        assert_eq!(
            crate::game::targeting::latest_tracked_set_id(&state),
            Some(foreign_set)
        );

        let ability = ResolvedAbility::new(
            (*delayed_def.effect).clone(),
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).expect("the delayed trigger installs");

        let delayed = state.delayed_triggers[0].ability.clone();
        let Effect::ChangeZoneAll { target, .. } = &delayed.effect else {
            panic!(
                "expected the payload's mass return, got {:?}",
                delayed.effect
            );
        };
        assert!(
            matches!(target, TargetFilter::TrackedSet { id } if *id == empty_chain_set),
            "the plural anaphor must bind the creating resolution's empty set, \
             not an unrelated earlier set: {target:?}"
        );

        let mut later_events = Vec::new();
        super::super::resolve_ability_chain(&mut state, &delayed, &mut later_events, 0)
            .expect("the delayed return resolves");
        assert_eq!(
            state.objects[&unrelated].zone,
            Zone::Exile,
            "an empty publication returns nothing, so the unrelated exiled card stays put"
        );
    }
}
