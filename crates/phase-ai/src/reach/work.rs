//! The work one decision may cost, and the only way this module lists the plays of a copy of the
//! game or makes one in it.

use std::cell::Cell;

use engine::ai_support::{candidate_actions, flat_priority_actions};
use engine::game::engine::apply_as_current_for_simulation;
#[cfg(test)]
use engine::game::perf_counters::{self, PerfCounterSnapshot};
use engine::game::turns::{steps_ahead, StepAhead};
use engine::types::actions::GameAction;
use engine::types::game_state::GameState;
use engine::types::player::PlayerId;

use super::ActionAdmission;

/// What is left of the work; `None` once something cost more than was left, after which nothing
/// more is listed or made. One of it is about 100,000 instructions of a processor.
pub(crate) struct Work {
    left: Cell<Option<u64>>,
    /// What the engine had done when it ran out.
    #[cfg(test)]
    made_when_out: Cell<Option<PerfCounterSnapshot>>,
}

impl Work {
    pub(crate) fn new(most: u64) -> Self {
        Work {
            left: Cell::new(Some(most)),
            #[cfg(test)]
            made_when_out: Cell::default(),
        }
    }

    /// More than any search can cost.
    pub(crate) fn unlimited() -> Self {
        Work::new(u64::MAX)
    }

    pub(super) fn is_out(&self) -> bool {
        self.left.get().is_none()
    }

    pub(super) fn spend(&self, cost: usize) {
        let Some(left) = self.left.get() else {
            return;
        };
        self.left.set(left.checked_sub(cost as u64));
        #[cfg(test)]
        if self.is_out() {
            self.made_when_out.set(Some(perf_counters::snapshot()));
        }
    }

    #[cfg(test)]
    pub(crate) fn made_when_out(&self) -> Option<PerfCounterSnapshot> {
        self.made_when_out.get()
    }

    /// Takes `cost`, and says whether what it is for may be done.
    pub(super) fn pays(&self, cost: usize) -> bool {
        self.spend(cost);
        !self.is_out()
    }

    /// Takes what a walk over `state`, such as a comparison with it, costs, and says whether it may
    /// be done.
    pub(super) fn looks_over(&self, state: &GameState) -> bool {
        self.pays(state.objects.len() / 4 + state.battlefield.len() / 4)
    }

    /// Makes `action` in `state`, and says whether it was made. Each object it moves and each mana
    /// it spends costs more, as it does to make.
    pub(super) fn act(&self, state: &mut GameState, action: GameAction) -> bool {
        let mana = |state: &GameState| -> usize {
            (state.players.iter().map(|seat| seat.mana_pool.total())).sum()
        };
        let (held, moved) = (mana(state), state.zone_changes_this_turn.len());
        let is_made = self.pays(8 + 3 * state.battlefield.len() / 5)
            && apply_as_current_for_simulation(state, action).is_ok();
        self.spend(4 * state.zone_changes_this_turn.len().saturating_sub(moved));
        self.spend(2 * held.saturating_sub(mana(state)));
        is_made
    }

    /// The steps that come for `player` before an opponent's turn does; `None` when the engine can't
    /// say or the work is out.
    pub(super) fn steps_ahead(
        &self,
        state: &GameState,
        player: PlayerId,
    ) -> Option<Vec<StepAhead>> {
        self.pays(5 + state.objects.len() / 12 + state.battlefield.len() / 8)
            .then(|| steps_ahead(state, player))
            .flatten()
    }

    /// The plays `state`'s priority offers, mana abilities aside.
    pub(super) fn plays(&self, state: &GameState) -> Vec<GameAction> {
        if !self.looks_over(state) {
            return Vec::new();
        }
        let plays = flat_priority_actions(state);
        let is_free = |play: &GameAction| {
            matches!(play, GameAction::PassPriority | GameAction::PlayLand { .. })
        };
        // The engine lists any other play only once it has tried it.
        self.tries(state, plays.iter().filter(|play| !is_free(play)).count());
        plays
    }

    /// Takes what trying `plays` plays of `state` on copies costs, and says whether more may be
    /// done.
    pub(super) fn tries(&self, state: &GameState, plays: usize) -> bool {
        self.pays(plays * (26 + state.objects.len() / 10))
    }

    /// The plays of `state` that `admission` lets through.
    pub(super) fn admitted_plays(
        &self,
        state: &GameState,
        admission: ActionAdmission<'_>,
    ) -> Vec<GameAction> {
        let mut plays = self.plays(state);
        plays.retain(|action| !self.is_out() && admission(state, action));
        plays
    }

    /// The answers the engine gives to `state`'s prompt.
    pub(super) fn answers(&self, state: &GameState) -> Vec<GameAction> {
        if !self.looks_over(state) {
            return Vec::new();
        }
        (candidate_actions(state).into_iter())
            .map(|candidate| candidate.action)
            .collect()
    }
}
