//! How many repetitions of a period the engine can REPRESENT: the player-resource scalars a
//! repetition edits are stored in fixed-width integers, and a final edit whose result does not fit
//! is refused (`effects::life::LifeChangeUnrepresentable`).
//!
//! An engine limit, never a rules one, so nothing here wears a CR number as its reason: CR 107.14
//! and CR 122.1 set no maximum on energy or a player counter. What the limit governs is the
//! loop-shortcut offer, which may state only a count its take can perform
//! (`game::engine::build_shortcut_schema`); without it an offer states a count whose take is then
//! rejected.
//!
//! Life is not bounded here: a life change stops at the `i32` limit it moves toward and never
//! fails (`GameState::apply_resolved_player_edit`), and the per-turn gained and lost tallies it
//! advances saturate at `u32::MAX`. Only the checked edits — energy and player counters — can
//! refuse a repetition.

use std::collections::BTreeMap;

use crate::types::events::GameEvent;
use crate::types::game_state::GameState;
use crate::types::player::{Player, PlayerCounterKind, PlayerId};

/// One player-resource scalar a final player edit writes with a CHECKED add — the fields
/// `GameState::apply_resolved_player_edit` refuses to overflow.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum PlayerScalar {
    /// CR 107.14 + CR 122.1: energy counters, a `u32`.
    Energy,
    /// The per-turn tally of energy paid or lost that every energy decrement adds to, a `u32`.
    EnergyPaidOrLostThisTurn,
    /// CR 122.1: a player counter of this kind, a `u32`.
    Counter(PlayerCounterKind),
}

impl PlayerScalar {
    fn read(self, player: &Player) -> i64 {
        match self {
            PlayerScalar::Energy => i64::from(player.energy),
            PlayerScalar::EnergyPaidOrLostThisTurn => {
                i64::from(player.energy_paid_or_lost_this_turn)
            }
            PlayerScalar::Counter(kind) => i64::from(player.player_counter(&kind)),
        }
    }

    /// The values the stored type holds, as the overflow check reads them. A `u32` scalar has no
    /// floor here: removing more than is there is a rules question (the cost cannot be paid),
    /// not an unrepresentable result.
    fn range(self) -> (Option<i64>, i64) {
        match self {
            PlayerScalar::Energy
            | PlayerScalar::EnergyPaidOrLostThisTurn
            | PlayerScalar::Counter(_) => (None, i64::from(u32::MAX)),
        }
    }
}

/// How one repetition moves a scalar, as offsets from its value where the repetition starts.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Excursion {
    /// Where it ends.
    net: i64,
    /// The highest it reaches on the way.
    highest: i64,
    /// The lowest it reaches on the way.
    lowest: i64,
}

impl Excursion {
    fn step(&mut self, delta: i64) {
        self.net += delta;
        self.highest = self.highest.max(self.net);
        self.lowest = self.lowest.min(self.net);
    }

    /// Whether a repetition starting at `start` stays on the near side of `limit`.
    fn fits(self, start: i64, limit: Limit, (floor, ceiling): (Option<i64>, i64)) -> bool {
        match limit {
            Limit::Ceiling => start.saturating_add(self.highest) <= ceiling,
            Limit::Floor => floor.is_none_or(|floor| start.saturating_add(self.lowest) >= floor),
        }
    }

    /// The `k`th repetition (from 1) of a period whose first two are `first` and `second`, as
    /// seen from `limit`. A change between them that moves toward `limit` recurs, so a period
    /// whose effect grows by a fixed amount (a gain per creature while each repetition makes a
    /// creature) keeps growing by it; a change that moves away from `limit` is taken not to
    /// recur, because it may be a one-off of the first repetition (a "first time each turn"
    /// trigger). Either way the count can only be understated.
    fn nth(first: Self, second: Self, k: i64, limit: Limit) -> Self {
        if k == 1 {
            return first;
        }
        let grown = |a: i64, b: i64| {
            let change = match limit {
                Limit::Ceiling => (b - a).max(0),
                Limit::Floor => (b - a).min(0),
            };
            b.saturating_add(change.saturating_mul(k - 2))
        };
        let net = grown(first.net, second.net);
        Self {
            net,
            highest: grown(first.highest, second.highest).max(net).max(0),
            lowest: grown(first.lowest, second.lowest).min(net).min(0),
        }
    }
}

/// Which end of a scalar's stored range a trajectory is stepped toward.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Limit {
    Ceiling,
    Floor,
}

/// The player-resource excursions of one performed repetition, read off the events it emitted.
///
/// The events are the measure because the overflow check runs at every final edit, and a
/// priority frame can sit on either side of several of them: a repetition that gains and then
/// loses inside one resolution peaks between frames.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PeriodExcursions {
    by_scalar: BTreeMap<(PlayerId, PlayerScalar), Excursion>,
}

impl PeriodExcursions {
    /// Folds one repetition's events, in the order they were emitted.
    pub(crate) fn of_events(events: &[GameEvent]) -> Self {
        let mut excursions = Self::default();
        for event in events {
            match event {
                GameEvent::EnergyChanged { player, delta } => {
                    let delta = i64::from(*delta);
                    excursions.step(*player, PlayerScalar::Energy, delta);
                    if delta < 0 {
                        excursions.step(*player, PlayerScalar::EnergyPaidOrLostThisTurn, -delta);
                    }
                }
                GameEvent::PlayerCounterChanged {
                    player,
                    counter_kind,
                    delta,
                } => {
                    excursions.step(
                        *player,
                        PlayerScalar::Counter(*counter_kind),
                        i64::from(*delta),
                    );
                }
                _ => {}
            }
        }
        excursions
    }

    /// The player-resource excursions of one performed repetition, read off the frames of a
    /// period in the loop-detection ring (newest last).
    #[cfg(test)]
    pub(crate) fn of_frames(frames: &[&GameState]) -> Self {
        let Some(&first) = frames.first() else {
            return Self::default();
        };
        let counter_kinds: std::collections::BTreeSet<_> = frames
            .iter()
            .flat_map(|f| {
                f.players
                    .iter()
                    .flat_map(|p| p.player_counters.keys().copied())
            })
            .chain(std::iter::once(PlayerCounterKind::Poison))
            .collect();
        let mut excursions = Self::default();
        for player in &first.players {
            let scalars = [PlayerScalar::Energy, PlayerScalar::EnergyPaidOrLostThisTurn]
                .into_iter()
                .chain(counter_kinds.iter().copied().map(PlayerScalar::Counter));
            for scalar in scalars {
                let start = scalar.read(player);
                let mut highest = 0i64;
                let mut lowest = 0i64;
                for frame in frames {
                    if let Some(p) = frame.players.iter().find(|p| p.id == player.id) {
                        let offset = scalar.read(p) - start;
                        highest = highest.max(offset);
                        lowest = lowest.min(offset);
                    }
                }
                if scalar == PlayerScalar::Energy {
                    // Conservative peak bound for energy: the total energy gained during the period
                    // is net_change + energy_paid_or_lost_change. This captures intra-frame peaks
                    // where energy is gained then paid within a single resolution (frame sampling
                    // only sees the net). The peak cannot exceed start + total_gained.
                    if let Some(last_p) = frames
                        .last()
                        .and_then(|last| last.players.iter().find(|p| p.id == player.id))
                    {
                        let delta_paid = i64::from(
                            last_p
                                .energy_paid_or_lost_this_turn
                                .saturating_sub(player.energy_paid_or_lost_this_turn),
                        );
                        let net = last_p.energy as i64 - player.energy as i64;
                        let total_gained = net + delta_paid;
                        if total_gained > 0 {
                            highest = highest.max(total_gained);
                        }
                    }
                }
                let net = frames
                    .last()
                    .and_then(|last| last.players.iter().find(|p| p.id == player.id))
                    .map_or(0, |last_p| scalar.read(last_p) - start);
                if net != 0 || highest != 0 || lowest != 0 {
                    excursions.by_scalar.insert(
                        (player.id, scalar),
                        Excursion {
                            net,
                            highest,
                            lowest,
                        },
                    );
                }
            }
        }
        excursions
    }

    /// Repetitions that `state` can represent when the cycle seen in `frames` repeats unchanged.
    #[cfg(test)]
    pub(crate) fn representable_over_frames(
        frames: &[&GameState],
        state: &GameState,
        budget: u32,
    ) -> Option<u32> {
        let cycle = Self::of_frames(frames);
        Self::representable_repetitions(&[cycle.clone(), cycle], state, budget)
    }

    fn step(&mut self, player: PlayerId, scalar: PlayerScalar, delta: i64) {
        if delta != 0 {
            self.by_scalar
                .entry((player, scalar))
                .or_default()
                .step(delta);
        }
    }

    /// The repetitions, up to `budget`, of a period whose first two replayed repetitions are
    /// `cycles` that `state` can represent: the fewest any scalar allows, or `None` when every
    /// scalar fits the whole budget.
    ///
    /// Each scalar is stepped repetition by repetition from its value on `state`, the board the
    /// repetitions start from, under [`Excursion::nth`], once toward each end of its range. A
    /// period whose effect grows faster than by a fixed amount per repetition is outside what
    /// two repetitions show; its take still refuses the repetition that does not fit. The
    /// per-turn tallies reset at a turn's start, so a period that crosses a turn is counted as if
    /// they did not, which can only understate.
    pub(crate) fn representable_repetitions(
        cycles: &[Self; 2],
        state: &GameState,
        budget: u32,
    ) -> Option<u32> {
        let [first, second] = cycles;
        let scalars: std::collections::BTreeSet<_> = first
            .by_scalar
            .keys()
            .chain(second.by_scalar.keys())
            .copied()
            .collect();
        scalars
            .into_iter()
            .filter_map(|(player, scalar)| {
                let value = scalar.read(state.players.iter().find(|p| p.id == player)?);
                let [a, b] = [first, second].map(|cycle| {
                    cycle
                        .by_scalar
                        .get(&(player, scalar))
                        .copied()
                        .unwrap_or_default()
                });
                [Limit::Ceiling, Limit::Floor]
                    .into_iter()
                    .filter_map(|limit| {
                        let mut start = value;
                        (1..=budget).find_map(|k| {
                            let repetition = Excursion::nth(a, b, i64::from(k), limit);
                            if !repetition.fits(start, limit, scalar.range()) {
                                return Some(k - 1);
                            }
                            start = start.saturating_add(repetition.net);
                            None
                        })
                    })
                    .min()
            })
            .min()
    }

    /// Repetitions that `state` can represent when a declared period repeats: the player-counter
    /// edits its signature states each repetition, stepped from their values on `state`. Poison
    /// is the one such edit a signature carries; life saturates and has no bound to state, and a
    /// declaration's pins re-aim life edits alone, so the count does not depend on them.
    pub fn representable_under_schedule(
        per_cycle: &crate::analysis::resource::PeriodicDelta,
        state: &GameState,
        budget: u32,
    ) -> Option<u32> {
        // The budget is a caller's own count and nothing clamps it, so it can exceed what one
        // offer may ever drive. A take cannot pass `MAX_SHORTCUT_CYCLES`, so a larger budget
        // answers exactly as the capped one does: a count that still fits past the cap narrows
        // nothing, which is what `None` states.
        let budget = budget.min(crate::game::engine::MAX_SHORTCUT_CYCLES);
        if budget == 0 {
            return Some(0);
        }
        let mut repetition = Self::default();
        for (&player, &delta_poison) in &per_cycle.delta.poison {
            repetition.step(
                player,
                PlayerScalar::Counter(PlayerCounterKind::Poison),
                delta_poison,
            );
        }
        Self::representable_repetitions(&[repetition.clone(), repetition], state, budget)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const P0: PlayerId = PlayerId(0);
    const BUDGET: u32 = 1_000;

    fn life(amount: i32) -> GameEvent {
        GameEvent::LifeChanged {
            position: Default::default(),
            player_id: P0,
            amount,
            new_total: Default::default(),
            damage_source: Default::default(),
        }
    }

    fn energy(delta: i32) -> GameEvent {
        GameEvent::EnergyChanged { player: P0, delta }
    }

    fn state_with_energy(energy: u32) -> GameState {
        let mut state = GameState::new_two_player(7);
        state.players[0].energy = energy;
        state
    }

    /// Two equal repetitions of `events`.
    fn constant(events: &[GameEvent], state: &GameState) -> Option<u32> {
        let cycle = PeriodExcursions::of_events(events);
        PeriodExcursions::representable_repetitions(&[cycle.clone(), cycle], state, BUDGET)
    }

    #[test]
    fn a_net_gain_counts_the_repetitions_up_to_the_stored_limit() {
        assert_eq!(
            constant(&[energy(2)], &state_with_energy(u32::MAX - 1498)),
            Some(749)
        );
        assert_eq!(
            constant(&[energy(2)], &state_with_energy(u32::MAX - 2)),
            Some(1)
        );
        assert_eq!(
            constant(&[energy(2)], &state_with_energy(u32::MAX - 1)),
            Some(0)
        );
        assert_eq!(
            constant(&[energy(2)], &state_with_energy(20)),
            None,
            "the budget fits"
        );
    }

    /// A repetition that gains 3 and then spends 1 peaks above where it ends, and the overflow
    /// check runs at the peak.
    #[test]
    fn the_peak_inside_a_repetition_binds_and_not_its_net() {
        // Starts MAX-6, MAX-4, MAX-2 peak at MAX-3, MAX-1, MAX+1: two fit.
        assert_eq!(
            constant(&[energy(3), energy(-1)], &state_with_energy(u32::MAX - 6)),
            Some(2)
        );
    }

    /// A gain that grows by one each repetition (2, 3, 4, ...) is stepped as it grows: from
    /// MAX-20 the totals 2, 5, 9, 14, 20 fit and the sixth (27) does not. Either repetition alone,
    /// extended as if constant, would state more.
    #[test]
    fn a_growing_gain_is_stepped_as_it_grows() {
        let cycles = [
            PeriodExcursions::of_events(&[energy(2)]),
            PeriodExcursions::of_events(&[energy(3)]),
        ];
        let state = state_with_energy(u32::MAX - 20);
        assert_eq!(
            PeriodExcursions::representable_repetitions(&cycles, &state, BUDGET),
            Some(5)
        );
        assert_eq!(constant(&[energy(3)], &state), Some(6));
    }

    /// A gain of 3, then 2 and 2 ever after (a one-off on the first repetition): the shrink
    /// between the replayed cycles is not carried forward. From MAX-10 the totals 3, 5, 7, 9 fit
    /// and the fifth (11) does not.
    #[test]
    fn a_shrinking_gain_is_not_carried_forward() {
        let cycles = [
            PeriodExcursions::of_events(&[energy(3)]),
            PeriodExcursions::of_events(&[energy(2)]),
        ];
        assert_eq!(
            PeriodExcursions::representable_repetitions(
                &cycles,
                &state_with_energy(u32::MAX - 10),
                BUDGET
            ),
            Some(4)
        );
    }

    /// Life saturates at the `i32` limits and its per-turn tallies at `u32::MAX`, so no life edit
    /// states a limit — whatever the total or the tallies already are.
    #[test]
    fn life_edits_state_no_limit() {
        let mut state = GameState::new_two_player(7);
        state.players[0].life = i32::MAX - 1;
        state.players[0].life_gained_this_turn = u32::MAX - 1;
        assert_eq!(constant(&[life(2)], &state), None);
        state.players[0].life = i32::MIN + 1;
        state.players[0].life_lost_this_turn = u32::MAX - 1;
        assert_eq!(constant(&[life(-5)], &state), None);
        assert_eq!(constant(&[life(4), life(-4)], &state), None);
    }

    #[test]
    fn energy_and_player_counters_are_bounded_at_their_stored_width() {
        let events = [
            energy(3),
            GameEvent::PlayerCounterChanged {
                player: P0,
                counter_kind: PlayerCounterKind::Experience,
                delta: 1,
            },
        ];
        let mut state = state_with_energy(u32::MAX - 7);
        assert_eq!(constant(&events, &state), Some(2));
        state.players[0].energy = 0;
        state.players[0]
            .player_counters
            .insert(PlayerCounterKind::Experience, u32::MAX - 4);
        assert_eq!(constant(&events, &state), Some(4));
    }

    /// A repetition the ring sampler sees only as a player-counter increment is bounded at that
    /// counter's stored width.
    ///
    /// This is the poison half of `of_frames`: `PlayerScalar::Counter(Poison)` reads the
    /// dedicated `poison_counters` field, and Poison is chained into every frame's counter kinds
    /// whether or not any frame carries a map entry, so a ring cycle that gains a poison counter
    /// states one last representable repetition at `u32::MAX - 1` and no limit at all below it.
    #[test]
    fn a_frame_measured_poison_increment_is_bounded_at_the_counter_width() {
        let cycle = |poison: u32| {
            let mut before = GameState::new_two_player(7);
            before.players[0].poison_counters = poison;
            let mut after = before.clone();
            after.players[0].poison_counters = poison + 1;
            (before, after)
        };

        let (before, after) = cycle(0);
        assert_eq!(
            PeriodExcursions::representable_over_frames(&[&before, &after], &before, BUDGET),
            None,
            "reach guard: with headroom the increment fits the whole budget"
        );
        let (before, after) = cycle(u32::MAX - 1);
        assert_eq!(
            PeriodExcursions::representable_over_frames(&[&before, &after], &before, BUDGET),
            Some(1),
            "one more increment fits a tally at the counter's last value"
        );
    }

    /// A declared period's signature states the poison it adds each repetition, and that bounds
    /// the count at the counter's stored width; a period with no such edit states no limit, and
    /// an empty budget answers zero.
    #[test]
    fn a_declared_periods_poison_bounds_the_count() {
        use crate::analysis::resource::{PeriodicDelta, ResourceVector};
        let poisoning = |per_repetition: i64| {
            let mut delta = ResourceVector::default();
            delta.poison.insert(P0, per_repetition);
            PeriodicDelta {
                delta,
                ..Default::default()
            }
        };
        let mut state = GameState::new_two_player(7);
        assert_eq!(
            PeriodExcursions::representable_under_schedule(&poisoning(2), &state, BUDGET),
            None,
            "reach guard: the budget fits"
        );
        state.players[0].poison_counters = u32::MAX - 5;
        assert_eq!(
            PeriodExcursions::representable_under_schedule(&poisoning(2), &state, BUDGET),
            Some(2)
        );
        assert_eq!(
            PeriodExcursions::representable_under_schedule(
                &PeriodicDelta::default(),
                &state,
                BUDGET
            ),
            None
        );
        assert_eq!(
            PeriodExcursions::representable_under_schedule(&poisoning(2), &state, 0),
            Some(0)
        );
    }

    /// Spending energy a repetition then restores leaves the energy total where it was, but
    /// each spend adds to the paid-or-lost tally; a period that moves no player resource states
    /// no limit at all.
    #[test]
    fn a_restored_energy_spend_is_bounded_only_by_its_tally() {
        let events = [energy(-2), energy(2)];
        let mut state = state_with_energy(2);
        assert_eq!(constant(&events, &state), None);
        state.players[0].energy_paid_or_lost_this_turn = u32::MAX - 5;
        assert_eq!(constant(&events, &state), Some(2));
        assert_eq!(constant(&[], &state), None);
    }
}
