//! CR 702.96b: Overload — transform every `target` in a spell's text to `each`.
//!
//! When a spell is cast with `CastingVariant::Overload`, its ability tree is
//! rewritten at cast-preparation time: target-bearing effects are promoted to
//! their all-matching counterparts. Per CR 702.96c the overloaded spell has
//! no targets, so the transformed effects carry no `TargetRef` slots and
//! target selection is naturally skipped.
//!
//! Single authority: every call site routes through [`transform_ability_def`].
//! No scattered `target → each` logic is permitted elsewhere.
//!
//! Effects transformed (covers the printed Overload corpus):
//! - `Destroy { target, cant_regenerate }` → `DestroyAll { target, cant_regenerate }`
//! - `Pump { power, toughness, target }` → `PumpAll { power, toughness, target }`
//! - `DealDamage { amount, target, damage_source }` → `DamageAll { amount, target, player_filter: None }`
//!   (the `damage_source` override is dropped: `DamageAll` always resolves
//!   with the resolving spell as the source per CR 120.3, which matches every
//!   overload card in the current corpus.)
//! - `Tap { target }` → `TapAll { target }`
//! - `Bounce { target, destination }` → `BounceAll { target, destination }`
//!   (the canonical mass-bounce variant; mirrors `Destroy` → `DestroyAll`
//!   and `Pump` → `PumpAll` in shape — see CR 400.7).
//! - `ChangeZone { destination, target, ... }` → `ChangeZoneAll { origin, destination, target }`
//!   (Winds of Abandon: "Exile target creature you don't control" → exile
//!   each. The single-target flags `enter_tapped`/`enter_transformed`/
//!   `enters_under`/`enters_attacking`/`up_to`/`enter_with_counters` are
//!   dropped — `ChangeZoneAll` does not carry them and the overload corpus
//!   exiles to a hidden zone where they have no semantics.)
//!
//! Effects with no all-matching counterpart (e.g. `Counter` — Counterflux)
//! are preserved unchanged; the overloaded cast simply has no useful effect
//! for those. CR 702.96a's clarification that the transformation applies
//! only to the word "target" in the spell's text matches this behavior.

#[cfg(test)]
use crate::types::ability::TapStateChange;
use crate::types::ability::{AbilityDefinition, Effect, EffectScope};

/// Transform an ability definition tree in place: rewrite every target-bearing
/// effect into its all-matching counterpart and recurse into `sub_ability`,
/// `else_ability`, and `mode_abilities`.
pub fn transform_ability_def(def: &mut AbilityDefinition) {
    transform_effect_in_place(def.effect.as_mut());
    if let Some(sub) = def.sub_ability.as_mut() {
        transform_ability_def(sub);
    }
    if let Some(els) = def.else_ability.as_mut() {
        transform_ability_def(els);
    }
    for mode in def.mode_abilities.iter_mut() {
        transform_ability_def(mode);
    }
}

/// CR 702.96b: Rewrite a single `Effect` in place. Leaves non-target-bearing
/// variants untouched.
fn transform_effect_in_place(effect: &mut Effect) {
    // Replace `*effect` only when we need to rebuild the enum variant. We use
    // `std::mem::replace` against a placeholder so we can move the owned
    // fields out of the old variant without cloning.
    let placeholder = Effect::Unimplemented {
        name: String::new(),
        description: None,
    };
    // CR 702.96a + CR 702.96c: Overload's text change replaces only the word
    // "target". A targetless, self-referential move — Mizzix's Mastery's trailing
    // "Exile Mizzix's Mastery" (`ChangeZone { target: SelfRef }`) — carries no
    // "target" to rewrite, so it must NOT be promoted to `ChangeZoneAll`. Doing so
    // would break the self-exile: `ChangeZoneAll` scans origin zones (defaulting to
    // the battlefield) for filter matches, but the resolving spell is on the stack,
    // so a `ChangeZoneAll { SelfRef }` finds nothing and the card falls to the
    // graveyard instead of exile. Leave the single-target self-move untouched.
    if let Effect::ChangeZone {
        target: crate::types::ability::TargetFilter::SelfRef,
        ..
    } = effect
    {
        return;
    }

    let owned = std::mem::replace(effect, placeholder);
    *effect = match owned {
        Effect::Destroy {
            target,
            cant_regenerate,
        } => Effect::DestroyAll {
            target,
            cant_regenerate,
        },
        Effect::Pump {
            power,
            toughness,
            target,
        } => Effect::PumpAll {
            power,
            toughness,
            target,
        },
        Effect::DealDamage {
            amount,
            target,
            damage_source: _,
            excess: _,
        } => Effect::DamageAll {
            amount,
            target,
            player_filter: None,
            damage_source: None,
        },
        // CR 702.96a + CR 701.26a/b: overload's text change (replace every
        // "target" with "each") promotes single-target tap/untap to its mass
        // scope, carrying the tap/untap polarity through. (Only the Tap polarity
        // appears in the current overload corpus; Untap promotion is
        // type-supported for parity.)
        Effect::SetTapState {
            target,
            scope: EffectScope::Single,
            state,
        } => Effect::SetTapState {
            target,
            scope: EffectScope::All,
            state,
        },
        // CR 702.96b + CR 400.7: Cyclonic Rift overload — promote
        // single-target Bounce to the canonical mass-bounce variant. Preserves
        // `destination` so top-of-library overloads (none in current corpus
        // but type-system-supported) thread through unchanged.
        Effect::Bounce {
            target,
            destination,
            ..
        } => Effect::BounceAll {
            target,
            destination,
            count: None,
        },
        // CR 702.96b + CR 701.13a: Winds of Abandon overload — promote the
        // single-target `ChangeZone` to its mass counterpart so "exile target
        // creature you don't control" becomes "exile each creature you don't
        // control". Single-target-only flags (enter_tapped, enter_transformed,
        // enters_under, enters_attacking, up_to, enter_with_counters)
        // are dropped — `ChangeZoneAll` carries no equivalents and the
        // overload corpus uses this only for hidden-zone exile where these
        // modifiers have no semantics.
        Effect::ChangeZone {
            // CR 608.2c: the instruction's performer survives the promotion.
            actor,
            origin,
            destination,
            target,
            library_shuffle,
            // Single-target-only modifiers — `ChangeZoneAll` carries no
            // equivalents and the overload corpus uses ChangeZone only for
            // hidden-zone exile where these have no semantics. Bind each
            // field by name (no `..`) so any new `ChangeZone` field added
            // upstream forces a deliberate decision here.
            owner_library: _, // dropped: ChangeZoneAll always uses target's library scope
            enter_transformed: _, // dropped: hidden-zone exile, no battlefield-side effect
            enters_under: _,  // dropped: hidden-zone exile, no controller swap (CR 110.2a)
            enter_tapped: _,  // dropped: hidden-zone exile, tap state irrelevant
            enters_attacking: _, // dropped: hidden-zone exile, combat irrelevant
            up_to: _,         // dropped: ChangeZoneAll has no count semantics
            enter_with_counters: _, // dropped: hidden-zone exile, no counters
            conditional_enter_with_counters: _, // dropped: hidden-zone exile, no counters
            face_down_profile: _, // dropped: overload corpus is hidden-zone exile, never face-down entry
            enters_modified_if: _, // dropped: hidden-zone exile, moved-object enter gate has no semantics (CR 614.12)
        } => Effect::ChangeZoneAll {
            actor,
            origin,
            destination,
            target,
            enters_under: None,
            enter_tapped: crate::types::zones::EtbTapState::Unspecified,
            enters_attacking: false,
            enter_with_counters: vec![],
            conditional_enter_with_counters: vec![],
            face_down_profile: None,
            library_position: None,
            library_shuffle,
            random_order: false,
        },
        // Effects without an all-matching counterpart (e.g. `Counter` for
        // Counterflux) are preserved as-is. No overload corpus card has a
        // meaningful transformation for these today.
        other => other,
    };
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::ability::{
        AbilityDefinition, AbilityKind, BounceSelection, Effect, PtValue, QuantityExpr,
        TargetFilter, TypeFilter, TypedFilter,
    };
    use crate::types::Zone;

    fn creature_filter() -> TargetFilter {
        TargetFilter::Typed(TypedFilter {
            type_filters: vec![TypeFilter::Creature],
            controller: None,
            properties: vec![],
        })
    }

    fn leaf(effect: Effect) -> AbilityDefinition {
        AbilityDefinition::new(AbilityKind::Spell, effect)
    }

    #[test]
    fn destroy_becomes_destroy_all() {
        let mut def = leaf(Effect::Destroy {
            target: creature_filter(),
            cant_regenerate: true,
        });
        transform_ability_def(&mut def);
        match *def.effect {
            Effect::DestroyAll {
                cant_regenerate, ..
            } => assert!(cant_regenerate),
            other => panic!("expected DestroyAll, got {other:?}"),
        }
    }

    #[test]
    fn pump_becomes_pump_all() {
        let mut def = leaf(Effect::Pump {
            power: PtValue::Fixed(-4),
            toughness: PtValue::Fixed(0),
            target: creature_filter(),
        });
        transform_ability_def(&mut def);
        assert!(matches!(*def.effect, Effect::PumpAll { .. }));
    }

    #[test]
    fn deal_damage_becomes_damage_all() {
        let mut def = leaf(Effect::DealDamage {
            amount: QuantityExpr::Fixed { value: 4 },
            target: creature_filter(),
            damage_source: None,
            excess: None,
        });
        transform_ability_def(&mut def);
        assert!(matches!(*def.effect, Effect::DamageAll { .. }));
    }

    #[test]
    fn tap_becomes_tap_all() {
        let mut def = leaf(Effect::SetTapState {
            target: creature_filter(),
            scope: EffectScope::Single,
            state: TapStateChange::Tap,
        });
        transform_ability_def(&mut def);
        assert!(matches!(
            *def.effect,
            Effect::SetTapState {
                scope: EffectScope::All,
                state: TapStateChange::Tap,
                ..
            }
        ));
    }

    #[test]
    fn bounce_becomes_bounce_all_with_destination_preserved() {
        // CR 702.96b + CR 400.7: Cyclonic Rift overload promotes
        // single-target `Bounce` to the canonical mass-bounce variant. Default
        // destination (`None`) means owner's hand at resolve time, matching
        // the single-target Bounce semantics.
        let mut def = leaf(Effect::Bounce {
            target: creature_filter(),
            destination: None,
            selection: BounceSelection::Targeted,
        });
        transform_ability_def(&mut def);
        match *def.effect {
            Effect::BounceAll {
                destination,
                ref target,
                count,
            } => {
                assert!(destination.is_none(), "default destination preserved");
                assert!(count.is_none(), "overload does not add counted bounce");
                assert!(matches!(target, TargetFilter::Typed(_)));
            }
            ref other => panic!("expected BounceAll, got {other:?}"),
        }

        // Confirm the destination override threads through unchanged.
        let mut def_lib = leaf(Effect::Bounce {
            target: creature_filter(),
            destination: Some(Zone::Library),
            selection: BounceSelection::Targeted,
        });
        transform_ability_def(&mut def_lib);
        match *def_lib.effect {
            Effect::BounceAll {
                destination: Some(dest),
                ..
            } => assert_eq!(dest, Zone::Library),
            ref other => panic!("expected BounceAll {{ destination: Library }}, got {other:?}"),
        }
    }

    /// CR 702.96b + CR 701.13a: Winds of Abandon overload — single-target
    /// `ChangeZone(exile target opponent's creature)` must promote to
    /// `ChangeZoneAll(exile each creature you don't control)`. The filter
    /// (controller=Opponent) survives unchanged so the mass exile only hits
    /// opponents' creatures, never the caster's own.
    #[test]
    fn change_zone_becomes_change_zone_all() {
        use crate::types::ability::ControllerRef;
        let mut def = leaf(Effect::ChangeZone {
            actor: crate::types::ability::LibraryInstructionActor::Controller,
            library_shuffle: Default::default(),
            origin: None,
            destination: Zone::Exile,
            target: TargetFilter::Typed(TypedFilter {
                type_filters: vec![TypeFilter::Creature],
                controller: Some(ControllerRef::Opponent),
                properties: vec![],
            }),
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
        });
        transform_ability_def(&mut def);
        match *def.effect {
            Effect::ChangeZoneAll {
                origin,
                destination,
                ref target,
                ..
            } => {
                assert!(origin.is_none());
                assert_eq!(destination, Zone::Exile);
                match target {
                    TargetFilter::Typed(tf) => {
                        assert_eq!(tf.controller, Some(ControllerRef::Opponent));
                        assert!(tf.type_filters.contains(&TypeFilter::Creature));
                    }
                    other => panic!("expected typed creature filter, got {other:?}"),
                }
            }
            ref other => panic!("expected ChangeZoneAll, got {other:?}"),
        }
    }

    /// CR 702.96b + CR 608.2c: the promotion keeps the move's performer.
    /// Synthetic actor: no printed overload move names a subject, so the
    /// Winds of Abandon move above carries a non-controller performer here.
    #[test]
    fn change_zone_promotion_keeps_the_actor() {
        use crate::types::ability::LibraryInstructionActor;
        let actor = LibraryInstructionActor::Player {
            player: TargetFilter::ParentTargetController,
        };
        let mut def = leaf(Effect::ChangeZone {
            actor: actor.clone(),
            library_shuffle: Default::default(),
            origin: None,
            destination: Zone::Exile,
            target: creature_filter(),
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
        });
        transform_ability_def(&mut def);
        match &*def.effect {
            Effect::ChangeZoneAll {
                actor: promoted, ..
            } => assert_eq!(promoted, &actor),
            other => panic!("expected ChangeZoneAll, got {other:?}"),
        }
    }

    /// CR 702.96a + CR 702.96c: Mizzix's Mastery's trailing "Exile Mizzix's
    /// Mastery" is a targetless, self-referential move (`ChangeZone { target:
    /// SelfRef }`). Overload's text change rewrites only the word "target", so
    /// this clause must stay a single-target `ChangeZone`. Promoting it to
    /// `ChangeZoneAll` would break the self-exile: that resolver scans the
    /// battlefield for filter matches, but the resolving spell is on the stack,
    /// so `ChangeZoneAll { SelfRef }` finds nothing and the card would fall to the
    /// graveyard instead of exile.
    #[test]
    fn change_zone_self_ref_not_promoted() {
        let mut def = leaf(Effect::ChangeZone {
            actor: crate::types::ability::LibraryInstructionActor::Controller,
            library_shuffle: Default::default(),
            origin: None,
            destination: Zone::Exile,
            target: TargetFilter::SelfRef,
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
        });
        transform_ability_def(&mut def);
        assert!(
            matches!(
                *def.effect,
                Effect::ChangeZone {
                    target: TargetFilter::SelfRef,
                    destination: Zone::Exile,
                    ..
                }
            ),
            "targetless self-exile must stay ChangeZone, got {:?}",
            def.effect
        );
    }

    /// CR 707.12 + CR 702.96a: Mizzix's Mastery overloaded — the top-level exile
    /// ("Exile target card …") promotes to `ChangeZoneAll` (target → each), the
    /// `CastCopyOfCard` copy/cast follows the exiled set unchanged, and the nested
    /// self-exile (`ChangeZone { SelfRef }`) is preserved. This is the exact tree
    /// the parser + fold produce for the overloaded card.
    #[test]
    fn mizzix_overload_tree_transforms_target_but_preserves_self_exile() {
        use crate::types::ability::ControllerRef;
        use crate::types::mana::ManaCost;
        let self_exile = leaf(Effect::ChangeZone {
            actor: crate::types::ability::LibraryInstructionActor::Controller,
            library_shuffle: Default::default(),
            origin: None,
            destination: Zone::Exile,
            target: TargetFilter::SelfRef,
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
        });
        let cast_copy = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::CastCopyOfCard {
                target: TargetFilter::TrackedSet {
                    id: crate::types::identifiers::TrackedSetId(0),
                },
                cost: ManaCost::zero(),
                count: None,
            },
        )
        .sub_ability(self_exile);
        let mut root = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::ChangeZone {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                origin: Some(Zone::Graveyard),
                destination: Zone::Exile,
                target: TargetFilter::Typed(TypedFilter {
                    type_filters: vec![TypeFilter::Instant],
                    controller: Some(ControllerRef::You),
                    properties: vec![],
                }),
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
        )
        .sub_ability(cast_copy);
        transform_ability_def(&mut root);

        // Top-level "target card" exile → mass exile.
        assert!(
            matches!(*root.effect, Effect::ChangeZoneAll { .. }),
            "top-level exile must promote, got {:?}",
            root.effect
        );
        let cast = root.sub_ability.as_ref().expect("cast-copy sub");
        assert!(
            matches!(*cast.effect, Effect::CastCopyOfCard { .. }),
            "CastCopyOfCard preserved, got {:?}",
            cast.effect
        );
        let exile = cast.sub_ability.as_ref().expect("self-exile sub");
        assert!(
            matches!(
                *exile.effect,
                Effect::ChangeZone {
                    target: TargetFilter::SelfRef,
                    ..
                }
            ),
            "self-exile preserved, got {:?}",
            exile.effect
        );
    }

    #[test]
    fn counter_preserved_unchanged() {
        let mut def = leaf(Effect::Counter {
            target: creature_filter(),
            source_rider: None,
            countered_spell_zone: None,
        });
        transform_ability_def(&mut def);
        assert!(matches!(*def.effect, Effect::Counter { .. }));
    }

    #[test]
    fn recurses_into_sub_ability() {
        let sub = leaf(Effect::Destroy {
            target: creature_filter(),
            cant_regenerate: false,
        });
        let mut parent = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::SetTapState {
                target: creature_filter(),
                scope: EffectScope::Single,
                state: TapStateChange::Tap,
            },
        )
        .sub_ability(sub);
        transform_ability_def(&mut parent);
        assert!(matches!(
            *parent.effect,
            Effect::SetTapState {
                scope: EffectScope::All,
                state: TapStateChange::Tap,
                ..
            }
        ));
        let sub_ref = parent.sub_ability.as_ref().expect("sub present");
        assert!(matches!(*sub_ref.effect, Effect::DestroyAll { .. }));
    }
}
