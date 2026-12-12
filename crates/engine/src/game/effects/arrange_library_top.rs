use super::player_scope_members;
use crate::game::targeting::resolve_effect_player_ref;
use crate::game::turn_control::decision_audience_for_player;
use crate::game::{players, quantity::resolve_quantity_with_targets};
use crate::types::ability::{Effect, EffectError, ResolvedAbility, TargetFilter};
use crate::types::game_state::{GameState, LibraryTopSet, WaitingFor};
use crate::types::resolved_commands::ResolvedPrivateLookCommand;
use crate::types::zones::Zone;

/// CR 701.20e: The chooser privately looks at every named library before arranging any.
pub(super) fn resolve(state: &mut GameState, ability: &ResolvedAbility) -> Result<(), EffectError> {
    let Effect::ArrangeLibraryTop { count, holder } = &ability.effect else {
        unreachable!("library arrangement resolver requires ArrangeLibraryTop")
    };
    let count = resolve_quantity_with_targets(state, count, ability).max(0) as usize;
    let chooser = ability.original_controller.unwrap_or(ability.controller);
    let holders = match holder {
        TargetFilter::PlayerMatching { player } => {
            player_scope_members(state, player, ability, players::apnap_order(state))
        }
        TargetFilter::Player
        | TargetFilter::Typed(_)
        | TargetFilter::Controller
        | TargetFilter::SourceController
        | TargetFilter::Owner
        | TargetFilter::OriginalController
        | TargetFilter::ScopedPlayer
        | TargetFilter::SpecificPlayer { .. }
        | TargetFilter::DeclaredPlayer { .. }
        | TargetFilter::TriggeringSpellController
        | TargetFilter::TriggeringSpellOwner
        | TargetFilter::TriggeringPlayer
        | TargetFilter::DefendingPlayer { .. }
        | TargetFilter::AttackedPlayerOrPlaneswalker
        | TargetFilter::EventTarget
        | TargetFilter::EventTargetController
        | TargetFilter::ParentTarget
        | TargetFilter::ParentTargetSlot { .. }
        | TargetFilter::ParentTargetController
        | TargetFilter::ParentTargetOwner
        | TargetFilter::Neighbor { .. }
        | TargetFilter::SourceChosenPlayer
        | TargetFilter::PostReplacementSourceController
        | TargetFilter::PostReplacementDamageSource
        | TargetFilter::PostReplacementDamageTarget
        | TargetFilter::PostReplacementDamageTargetOwner
        | TargetFilter::ChoiceResult
        | TargetFilter::ChoiceAssignment { .. } => {
            resolve_effect_player_ref(state, ability, holder)
                .into_iter()
                .collect()
        }
        TargetFilter::Opponent => resolve_effect_player_ref(state, ability, &TargetFilter::Player)
            .into_iter()
            .collect(),
        TargetFilter::None
        | TargetFilter::Any
        | TargetFilter::ControllerAndControlledPermanents { .. }
        | TargetFilter::SelfRef
        | TargetFilter::GrantingObject { .. }
        | TargetFilter::SourceOrPaired
        | TargetFilter::Not { .. }
        | TargetFilter::Or { .. }
        | TargetFilter::And { .. }
        | TargetFilter::StackAbility { .. }
        | TargetFilter::StackSpell
        | TargetFilter::CastingSpell
        | TargetFilter::SpecificObject { .. }
        | TargetFilter::PlayerWhoChoseLabel { .. }
        | TargetFilter::AttachedTo
        | TargetFilter::LastCreated
        | TargetFilter::LastRevealed
        | TargetFilter::LastZoneChanged
        | TargetFilter::CostPaidObject
        | TargetFilter::AmassedArmy
        | TargetFilter::ChosenCard
        | TargetFilter::TrackedSet { .. }
        | TargetFilter::TrackedSetFiltered { .. }
        | TargetFilter::ExiledBySource
        | TargetFilter::ExiledCardByIndex { .. }
        | TargetFilter::TriggeringSource
        | TargetFilter::TriggeringSourceController
        | TargetFilter::AffectedObjectOwner
        | TargetFilter::OriginalSource
        | TargetFilter::HasChosenName
        | TargetFilter::ChosenDamageSource { .. }
        | TargetFilter::Named { .. }
        | TargetFilter::AllPlayers => Vec::new(),
    };
    let mut storage = std::collections::HashSet::new();
    let sets: Vec<_> = holders
        .into_iter()
        .filter(|&holder| players::is_alive(state, holder))
        .filter(|&holder| storage.insert(state.zone_storage_seat(Zone::Library, holder)))
        .filter_map(|holder| {
            let cards: Vec<_> = state
                .library_of(holder)
                .iter()
                .take(count)
                .copied()
                .collect();
            (!cards.is_empty()).then_some(LibraryTopSet { holder, cards })
        })
        .collect();
    if !sets.is_empty() {
        let audience = decision_audience_for_player(state, chooser);
        // CR 701.20e: The chooser privately looks at the named libraries before arranging.
        // Record as private knowledge (per-viewer) and journal a private look
        // for the Undo boundary, without publishing to opponents.
        for set in &sets {
            state.remember_card_identities(audience.iter().copied(), &set.cards);
            let cause = state.current_or_begin_rules_execution_node();
            let _ = state
                .resolved_rules_journal
                .record_private_look(ResolvedPrivateLookCommand {
                    player: chooser,
                    card_ids: set.cards.clone(),
                    cause,
                });
        }
        state.waiting_for = WaitingFor::LibraryTopArrangement { chooser, sets };
    }
    Ok(())
}
