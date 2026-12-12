use serde::{Deserialize, Serialize};

use super::ability::{
    ContinuousModification, ProtectionDoesNotRemove, StaticCondition, TargetFilter,
    TriggerDefinitionRef, TriggerProducerOrigin,
};
use super::identifiers::{ObjectId, ObjectIncarnationRef};
use super::player::PlayerId;
use super::statics::StaticMode;

/// The seven layers of continuous effect evaluation per CR 613.
/// Sublayers of layer 7 (P/T) are represented as separate variants.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Layer {
    /// CR 613.1a: Layer 1 — Copy effects.
    Copy,
    /// CR 613.1b: Layer 2 — Control-changing effects.
    Control,
    /// CR 613.1c: Layer 3 — Text-changing effects.
    Text,
    /// CR 613.1d: Layer 4 — Type-changing effects.
    Type,
    /// CR 613.1e: Layer 5 — Color-changing effects.
    Color,
    /// CR 613.1f: Layer 6 — Ability-adding and ability-removing effects.
    Ability,
    /// CR 613.4a: Layer 7a — Characteristic-defining abilities that set P/T.
    CharDef,
    /// CR 613.4b: Layer 7b — Effects that set P/T to specific values.
    SetPT,
    /// CR 613.4c: Layer 7c — Effects that modify P/T (+N/+N).
    ModifyPT,
    /// CR 613.4c: Layer 7c — +1/+1, -1/-1, and asymmetric P/T counters modifying
    /// P/T. Counters are part of layer 7c (not a distinct sublayer), applied with
    /// the other 7c effects and therefore BEFORE the 7d switch. Kept as its own
    /// variant so the counter fold has a positional step in the layer loop; it
    /// must order before `SwitchPT` (applying counters after the switch would
    /// transpose asymmetric counters onto the wrong axis).
    CounterPT,
    /// CR 613.4d: Layer 7d — Effects that switch P/T.
    SwitchPT,
}

impl Layer {
    /// Returns all layer variants in evaluation order.
    pub fn all() -> &'static [Layer] {
        &[
            Layer::Copy,
            Layer::Control,
            Layer::Text,
            Layer::Type,
            Layer::Color,
            Layer::Ability,
            Layer::CharDef,
            Layer::SetPT,
            Layer::ModifyPT,
            Layer::CounterPT,
            Layer::SwitchPT,
        ]
    }

    /// Whether this layer uses dependency ordering per CR 613.
    /// Layers where one effect's outcome can change another effect's applicability.
    pub fn has_dependency_ordering(&self) -> bool {
        matches!(
            self,
            Layer::Copy
                | Layer::Control
                | Layer::Text
                | Layer::Type
                | Layer::Ability
                | Layer::CharDef
                | Layer::SetPT
                | Layer::ModifyPT
        )
    }
}

impl ContinuousModification {
    /// CR 613.2a: whether this modification is applied in layer 1 (copy).
    ///
    /// Panic-free companion to [`Self::layer`]. Six of `layer`'s arms are
    /// `unreachable!()` — `AddCounterOnEnter`, `SetStartingLoyalty`,
    /// `RemoveManaCost` and the three combat-assignment variants are consumed at
    /// copy resolution and never layered — so asking an arbitrary modification
    /// (one read out of a `CopyValues` payload, say) for its layer can abort.
    /// This answers the only layer question sublayer 1a needs without that
    /// hazard. The variant list is exactly `layer`'s `Layer::Copy` set;
    /// `copy_grants_continuous_static_covers_every_copy_layer_variant`
    /// (`game/layers.rs`) pins the two together.
    pub fn is_copy_layer(&self) -> bool {
        matches!(
            self,
            ContinuousModification::CopyValues { .. }
                | ContinuousModification::CopyChosen
                | ContinuousModification::SetName { .. }
                | ContinuousModification::RetainPrintedTriggerFromSource { .. }
                | ContinuousModification::RetainPrintedAbilityFromSource { .. }
                | ContinuousModification::RetainAllOtherAbilitiesFromSource
                | ContinuousModification::AddCopiedCountersOnEnter
        )
    }

    /// Returns the appropriate Layer for this modification type.
    pub fn layer(&self) -> Layer {
        match self {
            ContinuousModification::CopyValues { .. } => Layer::Copy,
            // CR 707.2c + CR 613.1a: parse-time marker for Metamorphic
            // Alteration's static copy. Layered at Copy purely for ordering; its
            // `apply_continuous_effect` arm is an explicit no-op (the real copy
            // is the latched `CopyValues` TCE installed at the choice answer).
            ContinuousModification::CopyChosen => Layer::Copy,
            // CR 707.9b + CR 613.1a: Copy-effect name override applies in Layer 1
            // after CopyValues, per timestamp order within the layer.
            ContinuousModification::SetName { .. } => Layer::Copy,
            ContinuousModification::SetTextName { .. } => Layer::Text,
            // CR 612.8 + CR 613.1c: Setting an object's name to the source's
            // chosen card name is a text-changing effect — Layer 3.
            ContinuousModification::SetChosenName => Layer::Text,
            // CR 612.1 + CR 613.1c: replacing a word in rules text is Layer 3.
            ContinuousModification::SubstituteTextWord { .. } => Layer::Text,
            ContinuousModification::AddPower { .. }
            | ContinuousModification::AddToughness { .. }
            | ContinuousModification::AddDynamicPower { .. }
            | ContinuousModification::AddDynamicToughness { .. } => Layer::ModifyPT,
            ContinuousModification::SetPower { .. }
            | ContinuousModification::SetToughness { .. }
            | ContinuousModification::SetPowerDynamic { .. }
            | ContinuousModification::SetToughnessDynamic { .. } => Layer::SetPT,
            ContinuousModification::SetDynamicPower { .. }
            | ContinuousModification::SetDynamicToughness { .. } => Layer::CharDef,
            ContinuousModification::AddKeyword { .. }
            | ContinuousModification::RemoveKeyword { .. }
            | ContinuousModification::RemoveChosenKeyword
            | ContinuousModification::AddChosenKeyword
            | ContinuousModification::AddDynamicKeyword { .. }
            // CR 613.1f: derived-cost cast-from-off-zone keyword grant is an
            // ability-adding effect (Layer 6). This is what makes the off-zone
            // collector's `effect.layer == Layer::Ability` filter retain it.
            | ContinuousModification::AddKeywordWithDerivedCost { .. }
            | ContinuousModification::GrantAbility { .. }
            | ContinuousModification::GrantAllActivatedAbilitiesOf { .. }
            | ContinuousModification::GrantAllTriggeredAbilitiesOf { .. }
            | ContinuousModification::GrantTrigger { .. }
            // CR 613.1f + CR 614.6: granting an object-hosted replacement is an
            // ability-adding effect (Layer 6), beside GrantTrigger.
            | ContinuousModification::GrantReplacement { .. }
            | ContinuousModification::RemoveAllAbilities
            | ContinuousModification::AddStaticMode { .. }
            | ContinuousModification::GrantStaticAbility { .. } => Layer::Ability,
            // CR 613.1d (Layer 4): type-changing effects cover an object's card
            // type, subtype, and/or supertype alike. Every arm below changes one
            // of those three, so they all resolve in the same layer.
            ContinuousModification::AddType { .. }
            | ContinuousModification::RemoveType { .. }
            | ContinuousModification::SetCardTypes { .. }
            | ContinuousModification::AddSubtype { .. }
            | ContinuousModification::RemoveSubtype { .. }
            | ContinuousModification::RemoveAllSubtypes { .. }
            | ContinuousModification::AddSupertype { .. }
            | ContinuousModification::RemoveSupertype { .. }
            | ContinuousModification::AddAllCreatureTypes
            | ContinuousModification::AddAllBasicLandTypes
            | ContinuousModification::AddAllLandTypes
            | ContinuousModification::AddChosenSubtype { .. }
            | ContinuousModification::SetBasicLandType { .. }
            | ContinuousModification::SetChosenBasicLandType => Layer::Type,
            // CR 122.1 + CR 614.1c: One-shot counter placement at copy
            // resolution. Consumed by the BecomeCopy / CopyTokenOf resolvers
            // before any continuous-effect machinery is reached. Reaching this
            // arm via `apply_continuous_effect` indicates a wiring bug.
            ContinuousModification::AddCounterOnEnter { .. } => unreachable!(
                "AddCounterOnEnter is consumed at resolution; never layered. \
                 Verify resolver dispatch in token_copy.rs / become_copy.rs."
            ),
            // CR 707.2 + CR 122.6: the copied-counters rider is a copy
            // exception that the enter-as-copy paths snapshot into concrete
            // `AddCounterOnEnter` exceptions (a direct `CopyTokenOf` exception
            // does not expand it). An unexpanded rider that reaches
            // the layer system anyway must fail closed rather than panic: it is
            // ordered with the copy effect it rides on (Layer 1, like
            // `CopyChosen`), and its `apply_continuous_effect` arm places no
            // counters and changes no characteristic.
            ContinuousModification::AddCopiedCountersOnEnter => Layer::Copy,
            // CR 707.9b + CR 306.5b/c: Starting loyalty exceptions are folded
            // into copied values before a copy is installed or a copy token's
            // loyalty counters are seeded, so they never become standalone
            // continuous-effect layer entries.
            ContinuousModification::SetStartingLoyalty { .. } => unreachable!(
                "SetStartingLoyalty is consumed at copy resolution; never layered. \
                 Verify resolver dispatch in token_copy.rs / become_copy.rs."
            ),
            // CR 707.9 + CR 202.1b: The "has no mana cost" copy exception is
            // consumed at copy resolution (token_copy.rs bakes it into the token;
            // become_copy.rs strips it from the copied values), exactly like
            // AddCounterOnEnter — it never flows through the layer system.
            // Reaching this arm indicates a wiring bug.
            ContinuousModification::RemoveManaCost => unreachable!(
                "RemoveManaCost is consumed at copy resolution; never layered. \
                 Verify resolver dispatch in token_copy.rs / become_copy.rs."
            ),
            ContinuousModification::SetColor { .. }
            | ContinuousModification::AddColor { .. }
            | ContinuousModification::AddChosenColor { .. } => Layer::Color,
            // CR 613.4d: Switch P/T is applied in layer 7d.
            ContinuousModification::SwitchPowerToughness => Layer::SwitchPT,
            ContinuousModification::AssignDamageFromToughness
            | ContinuousModification::AssignDamageAsThoughUnblocked
            | ContinuousModification::AssignNoCombatDamage => unreachable!(
                "combat-damage assignment rule modifications are applied after layer evaluation"
            ),
            // CR 613.2: Control-changing effects are applied in Layer 2.
            ContinuousModification::ChangeController => Layer::Control,
            // CR 613.1b + CR 725.5: designation-anchored control is a
            // control-changing effect — same layer, holder re-derived live.
            ContinuousModification::ChangeControllerToDesignation { .. } => Layer::Control,
            // CR 707.9a: A copy effect that grants "this ability" makes that
            // ability part of the copiable values. Applied at Layer 1 alongside
            // CopyValues / SetName so downstream copy effects observe the
            // retained ability when reading copiable values.
            ContinuousModification::RetainPrintedTriggerFromSource { .. }
            | ContinuousModification::RetainPrintedAbilityFromSource { .. }
            | ContinuousModification::RetainAllOtherAbilitiesFromSource => Layer::Copy,
        }
    }
}

/// An active continuous effect targeting a specific layer, collected during evaluation.
#[derive(Debug, Clone)]
pub struct ActiveContinuousEffect {
    pub source_id: ObjectId,
    pub controller: PlayerId,
    /// Index into the source object's `static_definitions` array, or `None` for
    /// transient effects that have no backing static definition on any object.
    pub def_index: Option<usize>,
    /// For transient effects (those derived from a `TransientContinuousEffect`),
    /// the originating transient's stable `id`. `None` for static-derived effects.
    /// Used by source-attribution display so the frontend can resolve back to
    /// the canonical `TransientContinuousEffect` (which carries the snapshotted
    /// source name for spells whose source has left the stack).
    pub transient_id: Option<u64>,
    /// Exact static or transient producer identity used when this effect
    /// creates a recipient-local trigger occurrence. Synthetic effects that
    /// cannot create trigger definitions leave this absent.
    pub trigger_producer_origin: Option<TriggerProducerOrigin>,
    /// For `GrantAllTriggeredAbilitiesOf`, the exact provider occurrence whose
    /// triggered ability was expanded into this synthetic Layer-6 effect. This
    /// is separate from the host producer origin: replacing an otherwise
    /// byte-identical provider occurrence must retire the old recipient grant
    /// and allocate a new one (CR 113.2c).
    pub expanded_trigger_provider: Option<TriggerDefinitionRef>,
    /// Index of this modification within the originating source's
    /// `modifications` vector (`StaticDefinition.modifications` or
    /// `TransientContinuousEffect.modifications`). Used by source-attribution
    /// display to identify which specific `ContinuousModification` a multi-
    /// modification source (e.g., Akroma's Memorial granting many keywords)
    /// contributed to the recipient.
    pub mod_index: usize,
    pub layer: Layer,
    pub timestamp: u64,
    pub modification: ContinuousModification,
    pub affected_filter: TargetFilter,
    pub condition: Option<StaticCondition>,
    pub mode: StaticMode,
    /// True for characteristic-defining abilities (CDAs), which are processed
    /// before other effects within their layer per CR 604.3.
    pub characteristic_defining: bool,
    /// CR 201.5a: the granter stamped on the static this effect comes from.
    pub granter: Option<ObjectIncarnationRef>,
    /// CR 109.5 + CR 701.21a: installer-resolved actor binding carried from
    /// `TransientContinuousEffect::bound_actor` for transient-derived effects
    /// (`None` for static-derived effects, which are always object-wide).
    /// The layer-6 graft arm stamps it onto grafted prohibition defs as their
    /// `source_controller` anchor so actor-bound grafts stay exact.
    pub bound_actor: Option<PlayerId>,
    /// CR 702.16n: the rider of the definition that produced this effect.
    pub protection_rider: Option<ProtectionRiderGrant>,
}

/// CR 702.16n + CR 702.16p: the "this effect doesn't remove …" rider of the
/// exact static that produced one protection grant. `source` is the object that
/// has that static: the object "this Aura" names (CR 702.16n), and the holder of
/// the CR 702.16p start snapshot. For a synthesized granted-static child that is
/// the recipient (CR 113.7: an ability's source is the object that generated
/// it), never the granting host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProtectionRiderGrant {
    pub source: ObjectId,
    pub occurrence: ProtectionGrantOccurrence,
    /// Index of the protection modification within that static.
    pub mod_index: usize,
    pub does_not_remove: ProtectionDoesNotRemove,
}

/// CR 702.16p: which effect occurrence on `ProtectionRiderGrant::source`
/// produced a protection grant. It names the effect, never the slot a granted
/// static happens to occupy after a layer pass, so an unrelated grant starting
/// or ending on the same object cannot make the effect look newly started.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(tag = "type", content = "data")]
pub enum ProtectionGrantOccurrence {
    /// The source's own printed or copiable static, by its index in the static
    /// list a full pass gathers. That list is the object's base statics (after
    /// the copy layer): each full pass resets `static_definitions` to
    /// `base_static_definitions`, and layer 6 only appends granted statics
    /// after them. So the index names the same own static however many grants
    /// start or end, which is why it can key a snapshot. Only a change to the
    /// base statics themselves (a copy effect starting or ending) can move it.
    /// The engine test `own_static_index_is_a_base_prefix_index` pins that
    /// prefix property; a change to how grants are installed must keep it or
    /// key this occurrence by something else.
    Static { definition_index: usize },
    /// CR 613.1f: a static granted to the source by this exact layer grant
    /// occurrence (the producing `GrantStaticAbility`), whichever slot layer 6
    /// installs it in. Byte-identical grants from different producers stay
    /// distinct (CR 113.2c).
    Granted { origin: TriggerProducerOrigin },
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::ability::{CopiableValues, TextSubstitutionSpec, TextWordDomain};
    use crate::types::keywords::Keyword;
    use crate::types::mana::ManaColor;

    #[test]
    fn layer_all_returns_eleven_variants() {
        assert_eq!(Layer::all().len(), 11);
    }

    #[test]
    fn layer_ordering_is_correct() {
        let all = Layer::all();
        for i in 1..all.len() {
            assert!(
                all[i - 1] < all[i],
                "Layer {:?} should be before {:?}",
                all[i - 1],
                all[i]
            );
        }
    }

    #[test]
    fn dependency_ordering_layers() {
        assert!(Layer::Copy.has_dependency_ordering());
        assert!(Layer::Type.has_dependency_ordering());
        assert!(Layer::Ability.has_dependency_ordering());
        assert!(Layer::ModifyPT.has_dependency_ordering());
        assert!(!Layer::SwitchPT.has_dependency_ordering());
        assert!(!Layer::CounterPT.has_dependency_ordering());
    }

    #[test]
    fn continuous_modification_layer_mapping() {
        assert_eq!(
            ContinuousModification::CopyValues {
                values: Box::new(CopiableValues {
                    name: "Clone".to_string(),
                    mana_cost: crate::types::mana::ManaCost::default(),
                    color: vec![],
                    card_types: crate::types::card_type::CardType::default(),
                    power: None,
                    toughness: None,
                    loyalty: None,
                    printed_loyalty: None,
                    keywords: vec![],
                    abilities: Default::default(),
                    trigger_definitions: Default::default(),
                    trigger_printed_origins: Default::default(),
                    replacement_definitions: Default::default(),
                    static_definitions: Default::default(),
                    room_halves: None,
                    prepare_face: None,
                    name_origin: Default::default(),
                }),
                display: Default::default(),
            }
            .layer(),
            Layer::Copy
        );
        // CR 612.8 + CR 613.1c: SetChosenName is a text-changing effect (Layer 3).
        assert_eq!(ContinuousModification::SetChosenName.layer(), Layer::Text);
        // CR 612.1 + CR 613.1c: a text-word substitution is a Layer 3 effect.
        assert_eq!(
            ContinuousModification::SubstituteTextWord {
                substitution: TextSubstitutionSpec::Chosen {
                    domains: vec![TextWordDomain::ColorWord],
                },
            }
            .layer(),
            Layer::Text
        );
        assert_eq!(
            ContinuousModification::SetTextName {
                name: "Legitimate Businessperson".to_string(),
            }
            .layer(),
            Layer::Text
        );
        assert_eq!(
            ContinuousModification::AddPower { value: 1 }.layer(),
            Layer::ModifyPT
        );
        assert_eq!(
            ContinuousModification::AddToughness { value: 1 }.layer(),
            Layer::ModifyPT
        );
        assert_eq!(
            ContinuousModification::SetPower { value: 3 }.layer(),
            Layer::SetPT
        );
        assert_eq!(
            ContinuousModification::SetToughness { value: 3 }.layer(),
            Layer::SetPT
        );
        assert_eq!(
            ContinuousModification::AddKeyword {
                keyword: Keyword::Flying
            }
            .layer(),
            Layer::Ability
        );
        assert_eq!(
            ContinuousModification::RemoveKeyword {
                keyword: Keyword::Defender
            }
            .layer(),
            Layer::Ability
        );
        assert_eq!(
            ContinuousModification::GrantAbility {
                definition: Box::new(crate::types::ability::AbilityDefinition::new(
                    crate::types::ability::AbilityKind::Spell,
                    crate::types::ability::Effect::Unimplemented {
                        name: "Hexproof".to_string(),
                        description: None,
                    },
                ))
            }
            .layer(),
            Layer::Ability
        );
        assert_eq!(
            ContinuousModification::RemoveAllAbilities.layer(),
            Layer::Ability
        );
        assert_eq!(
            ContinuousModification::AddType {
                core_type: crate::types::card_type::CoreType::Artifact
            }
            .layer(),
            Layer::Type
        );
        assert_eq!(
            ContinuousModification::RemoveType {
                core_type: crate::types::card_type::CoreType::Creature
            }
            .layer(),
            Layer::Type
        );
        // CR 613.1d: SetCardTypes / RemoveAllSubtypes are type-changing (Layer 4).
        assert_eq!(
            ContinuousModification::SetCardTypes {
                core_types: vec![
                    crate::types::card_type::CoreType::Artifact,
                    crate::types::card_type::CoreType::Creature,
                ]
            }
            .layer(),
            Layer::Type
        );
        assert_eq!(
            ContinuousModification::RemoveAllSubtypes {
                set: crate::types::card_type::SubtypeSet::Creature
            }
            .layer(),
            Layer::Type
        );
        assert_eq!(
            ContinuousModification::SetColor {
                colors: vec![ManaColor::Blue]
            }
            .layer(),
            Layer::Color
        );
        assert_eq!(
            ContinuousModification::AddColor {
                color: ManaColor::Red
            }
            .layer(),
            Layer::Color
        );
        assert_eq!(
            ContinuousModification::ChangeController.layer(),
            Layer::Control
        );
        // CR 613.1d: SetBasicLandType is a type-changing effect (Layer 4).
        assert_eq!(
            ContinuousModification::SetBasicLandType {
                land_type: crate::types::ability::BasicLandType::Mountain,
            }
            .layer(),
            Layer::Type
        );
        // CR 613.4d: SwitchPowerToughness is layer 7d.
        assert_eq!(
            ContinuousModification::SwitchPowerToughness.layer(),
            Layer::SwitchPT
        );
    }
}
