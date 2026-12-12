use std::sync::Arc;

use crate::types::ability::{ContinuousModification, StaticDefinition, TargetFilter};
use crate::types::card_type::SubtypeSet;
use crate::types::keywords::Keyword;
use crate::types::mana::{ManaColor, ManaCost};

/// The copiable characteristic axes an "except" clause supplies while copying.
///
/// CR 707.9d excludes a copied characteristic-defining ability when a copy
/// exception does not copy, retains, or supplies values for that characteristic.
/// These axes deliberately describe only the characteristics this engine's
/// typed copy-exception vocabulary can override.
#[derive(Clone, Copy, Default)]
struct CopyExceptionOverrides {
    card_types: bool,
    creature_subtypes: bool,
    color: bool,
    sets_color: bool,
    power: bool,
    toughness: bool,
}

impl CopyExceptionOverrides {
    fn from_modifications(modifications: &[ContinuousModification]) -> Self {
        let mut overrides = Self::default();
        for modification in modifications {
            match modification {
                ContinuousModification::SetCardTypes { .. } => overrides.card_types = true,
                ContinuousModification::RemoveAllSubtypes {
                    set: SubtypeSet::Creature,
                } => overrides.creature_subtypes = true,
                // CR 707.9d applies when an exception adds a color in addition
                // to the copied object's other colors, too (Lazotep Convert).
                ContinuousModification::AddColor { .. } => overrides.color = true,
                ContinuousModification::SetColor { .. } => {
                    overrides.color = true;
                    overrides.sets_color = true;
                }
                ContinuousModification::SetPower { .. }
                | ContinuousModification::SetPowerDynamic { .. } => overrides.power = true,
                ContinuousModification::SetToughness { .. }
                | ContinuousModification::SetToughnessDynamic { .. } => overrides.toughness = true,
                _ => {}
            }
        }
        overrides
    }

    fn is_empty(self) -> bool {
        !self.card_types && !self.creature_subtypes && !self.color && !self.power && !self.toughness
    }
}

/// Source CDA pruning for a copy exception.
///
/// `definitions` retains every source definition that this typed vocabulary
/// cannot classify. `all_definitions_classified` is separate because a
/// permanent-copy snapshot must retain its legacy layered representation when
/// any source CDA could define an unknown characteristic.
pub(crate) struct CopyExceptionCdaPruning {
    pub(crate) definitions: Vec<StaticDefinition>,
    pub(crate) all_definitions_classified: bool,
    restore_colors_from_cost: bool,
}

impl CopyExceptionCdaPruning {
    /// CR 202.2 + CR 707.9b/d: A copy omitting Devoid can retain the colors
    /// of the copied mana cost. The printed Devoid face stores an empty color
    /// set, so restore those colors before adding the exception's colors.
    /// Existing copiable colors and an explicit SetColor keep precedence.
    pub(crate) fn restore_mana_cost_colors(&self, colors: &mut Vec<ManaColor>, cost: &ManaCost) {
        if self.restore_colors_from_cost && colors.is_empty() {
            *colors = crate::game::printed_cards::derive_colors_from_mana_cost(cost);
        }
    }
}

/// Prunes source CDAs whose defined characteristic is overridden by a copy
/// exception, retaining only an individual CDA whose shape is outside the
/// typed vocabulary.
///
/// CR 707.9d: this is shared by permanent-copy snapshots and copy-token body
/// materialization, because both paths establish the copied object's copiable
/// values. An unclassified CDA cannot justify its own deletion, but must not
/// stop a separate, classified CDA from being pruned.
pub(crate) fn prune_copy_exception_overridden_cdas(
    definitions: &Arc<Vec<StaticDefinition>>,
    keywords: &mut Vec<Keyword>,
    modifications: &[ContinuousModification],
) -> CopyExceptionCdaPruning {
    let overrides = CopyExceptionOverrides::from_modifications(modifications);
    if overrides.is_empty() {
        return CopyExceptionCdaPruning {
            definitions: definitions.as_ref().clone(),
            all_definitions_classified: true,
            restore_colors_from_cost: false,
        };
    }

    let mut retained = Vec::with_capacity(definitions.len());
    let mut all_definitions_classified = true;
    let mut removed_devoid = false;
    for definition in definitions.iter() {
        if !definition.characteristic_defining {
            retained.push(definition.clone());
            continue;
        }

        let Some(axes) = cda_defined_axes(definition) else {
            all_definitions_classified = false;
            retained.push(definition.clone());
            continue;
        };
        let overridden = (axes.card_types && overrides.card_types)
            || (axes.creature_subtypes && overrides.creature_subtypes)
            || (axes.color && overrides.color)
            || (axes.power && overrides.power)
            || (axes.toughness && overrides.toughness);
        if !overridden {
            retained.push(definition.clone());
            continue;
        }

        // CR 109.3 + CR 707.9d: Card types and subtypes are distinct
        // characteristics. Remove Changeling (CR 702.73a) only when creature
        // subtypes are replaced. Remove Devoid (CR 702.114a) when color is
        // overridden.
        let keyword = match (&definition.affected, definition.modifications.as_slice()) {
            (Some(TargetFilter::SelfRef), [ContinuousModification::AddAllCreatureTypes]) => {
                Some(Keyword::Changeling)
            }
            (Some(TargetFilter::SelfRef), [ContinuousModification::SetColor { colors }])
                if colors.is_empty() =>
            {
                removed_devoid |= keywords.contains(&Keyword::Devoid);
                Some(Keyword::Devoid)
            }
            _ => None,
        };
        if let Some(keyword) = keyword {
            keywords.retain(|candidate| candidate != &keyword);
        }
    }
    CopyExceptionCdaPruning {
        definitions: retained,
        all_definitions_classified,
        restore_colors_from_cost: removed_devoid && !overrides.sets_color,
    }
}

/// A CDA definition is removable as a whole only when each of its modifications
/// has a known characteristic axis. A fixed P/T pair defines both axes.
fn cda_defined_axes(definition: &StaticDefinition) -> Option<CopyExceptionOverrides> {
    let mut axes = CopyExceptionOverrides::default();
    for modification in &definition.modifications {
        match modification {
            ContinuousModification::AddAllCreatureTypes => axes.creature_subtypes = true,
            ContinuousModification::SetDynamicPower { .. }
            | ContinuousModification::SetPower { .. } => axes.power = true,
            ContinuousModification::SetDynamicToughness { .. }
            | ContinuousModification::SetToughness { .. } => axes.toughness = true,
            ContinuousModification::SetColor { .. } => axes.color = true,
            _ => return None,
        }
    }
    Some(axes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::ability::QuantityExpr;

    /// CR 707.9d + CR 613.4a/b: Saw in Half-style dynamic base P/T exceptions
    /// replace the corresponding value of a copied P/T CDA.
    #[test]
    fn dynamic_pt_copy_exception_prunes_corresponding_cda_axes() {
        let definitions = Arc::new(vec![
            StaticDefinition::continuous()
                .affected(TargetFilter::SelfRef)
                .cda()
                .modifications(vec![ContinuousModification::SetDynamicPower {
                    value: QuantityExpr::Fixed { value: 2 },
                }]),
            StaticDefinition::continuous()
                .affected(TargetFilter::SelfRef)
                .cda()
                .modifications(vec![ContinuousModification::SetDynamicToughness {
                    value: QuantityExpr::Fixed { value: 3 },
                }]),
        ]);

        let pruned = prune_copy_exception_overridden_cdas(
            &definitions,
            &mut Vec::new(),
            &[
                ContinuousModification::SetPowerDynamic {
                    value: QuantityExpr::Fixed { value: 1 },
                },
                ContinuousModification::SetToughnessDynamic {
                    value: QuantityExpr::Fixed { value: 1 },
                },
            ],
        );

        assert!(pruned.all_definitions_classified);
        assert!(pruned.definitions.is_empty());
    }

    /// CR 707.9d + CR 702.73a: an exception that replaces the creature
    /// subtypes drops the changeling keyword with its CDA; any other exception
    /// keeps both (a card-type change leaves the CDA to the layer system, which
    /// withholds creature subtypes from an object that cannot have them).
    #[test]
    fn changeling_keyword_follows_its_creature_type_cda() {
        let definitions = Arc::new(vec![crate::database::synthesis::changeling_cda_definition()]);
        for (exception, copied) in [
            (
                ContinuousModification::RemoveAllSubtypes {
                    set: SubtypeSet::Creature,
                },
                false,
            ),
            (
                ContinuousModification::RemoveAllSubtypes {
                    set: SubtypeSet::Land,
                },
                true,
            ),
            (
                ContinuousModification::AddSubtype {
                    subtype: "Zombie".to_string(),
                },
                true,
            ),
        ] {
            let mut keywords = vec![Keyword::Changeling, Keyword::Flying];
            let pruned =
                prune_copy_exception_overridden_cdas(&definitions, &mut keywords, &[exception]);
            let expected_keywords = if copied {
                vec![Keyword::Changeling, Keyword::Flying]
            } else {
                vec![Keyword::Flying]
            };
            assert_eq!(keywords, expected_keywords);
            assert_eq!(!pruned.definitions.is_empty(), copied);
        }
    }
}
