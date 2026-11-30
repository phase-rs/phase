use super::player_scope_members;
use crate::game::targeting::resolve_effect_player_ref;
use crate::game::turn_control::decision_audience_for_player;
use crate::game::{players, quantity::resolve_quantity_with_targets};
use crate::types::ability::{Effect, EffectError, ResolvedAbility, TargetFilter};
use crate::types::game_state::{GameState, LibraryTopSet, WaitingFor};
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
        filter if filter.is_context_ref() || matches!(filter, TargetFilter::Player) => {
            resolve_effect_player_ref(state, ability, filter)
                .into_iter()
                .collect()
        }
        // A restricted announced-player slot (such as target opponent).
        _ => resolve_effect_player_ref(state, ability, &TargetFilter::Player)
            .into_iter()
            .collect(),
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
        for set in &sets {
            state.remember_card_identities(audience.iter().copied(), &set.cards);
        }
        state.waiting_for = WaitingFor::LibraryTopArrangement { chooser, sets };
    }
    Ok(())
}
