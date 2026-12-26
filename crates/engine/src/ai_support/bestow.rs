//! The live bestow-or-creature choice, for AI choice selection.

use crate::game::casting::bestow_targets;
use crate::types::ability::TargetRef;
use crate::types::actions::{AlternativeCastDecision, GameAction};
use crate::types::game_state::{AlternativeCastKeyword, CastingVariant, GameState, WaitingFor};
use crate::types::identifiers::ObjectId;
use crate::types::player::PlayerId;

/// A displayed prompt that offers a card both bestowed and as a creature.
#[derive(Debug, Clone, PartialEq)]
pub struct BestowPromptFacts {
    pub player: PlayerId,
    pub object_id: ObjectId,
    /// Casts the card for its mana cost, as a creature.
    pub creature_action: GameAction,
}

impl BestowPromptFacts {
    /// What the bestowed Aura could enchant. Clones the state.
    pub fn legal_targets(&self, state: &GameState) -> Vec<TargetRef> {
        bestow_targets(state, self.player, self.object_id)
    }
}

/// CR 702.103a: `None` unless both ways to cast the card are on offer.
pub fn bestow_prompt_facts(state: &GameState) -> Option<BestowPromptFacts> {
    let (player, object_id, creature_action) = match &state.waiting_for {
        WaitingFor::AlternativeCastChoice {
            player,
            object_id,
            keyword: AlternativeCastKeyword::Bestow,
            ..
        } => (
            *player,
            *object_id,
            GameAction::ChooseAlternativeCast {
                choice: AlternativeCastDecision::Normal,
            },
        ),
        WaitingFor::CastingVariantChoice {
            player,
            object_id,
            options,
            ..
        } => {
            let index_of = |variant: CastingVariant| {
                options.iter().position(|option| option.variant == variant)
            };
            index_of(CastingVariant::Bestow)?;
            (
                *player,
                *object_id,
                GameAction::ChooseCastingVariant {
                    index: index_of(CastingVariant::Normal)?,
                },
            )
        }
        _ => return None,
    };
    Some(BestowPromptFacts {
        player,
        object_id,
        creature_action,
    })
}
